//! OMEN runtime coordinator, static validator, role binding resolver, scheduler, durable outbox,
//! obligations, explanations, bounded reachability analysis, counterfactual branching,
//! coordinated checkpoints, and invariant verification (spec 11-28, 30.1).

mod dedup;
mod ownership;
mod traces;
pub use ownership::Reservations;
use dedup::TriggerDedup;
use ownership::InputReceipts;
use traces::SelectionTraces;
use crate::decision::{reason, source, DecisionAnswer, DecisionPoint, DecisionRequest, RejectedCandidate, RoleChoice};
use crate::logic::CondExpr;
use crate::logic::{evaluate_cond, is_statically_contradictory, EvalResult, TriBool};
use crate::provider::WorldView;
use crate::compiled::Compiled;
use crate::eval::{Sched, Verdict};
use crate::names::Names;
use crate::program::Bound;
use crate::routing::{EventIndex, Reason, EXCLUSION_RESERVED, WORK_LIMIT_REACHED};
use crate::program::EvalCx;
use crate::table::{InstanceTable, Outbox};
use nexus::Label;
use crate::schema::{
    ArchivedReferencePolicy, AssertionKind, BindingCorrelation, BindingScope, ContentPack, ControlPolicy, EdgeDef, EdgeKind, EdgeScope, FailurePolicy, GraphDef, LateResultPolicy, NarrativeEffect, NodeDef, RepeatScope,
    RetentionLimits, RoleMode, SuspensionPolicy,
};
use crate::state::{
    AssertionRecord, BindingRecord, BindingReference, DisclosureRecord, ExternalRequest, GraphInstance,
    InstanceStatus, NarrativeEvent, ObligationRecord, ObligationStatus, Occurrence,
    OccurrenceStatus, RequestStatus, REQUEST_SCHEMA_VERSION,
};
use crate::vocabulary::{InputType, JournalEventType, DISCLOSE, PLACE_HOLD, PUBLIC_POLICY, RELEASE_HOLD};
use nexus::message::{req, req_int, req_str};
use nexus::{json, ErrorCode, NexusError, Observer, Receipt, Result, Shared, Status, Tick, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The format of the checkpoint envelope [`OmenDomain::export_checkpoint`] writes and [`OmenDomain::restore_checkpoint`]
/// reads (spec 27.1): `{ body: { format_version, engine_version, domain_id, world_id, content_hash, state, state_hash,
/// journal, traces: { selection: { occurrence: trace }, activation: [decision] }, migrations: [id], request_schema_version },
/// checksum }`, the checksum over the body. `traces` is optional on reading: a checkpoint without it restores with no
/// traces. Format 2 is this release's; format 1 is restored through [`CHECKPOINT_MIGRATION_1_TO_2`].
pub const CHECKPOINT_FORMAT_VERSION: i64 = 2;

/// The checkpoint format this engine wrote before this release (BA-CAR-001, BA-CAR-002 fix round 1): the same records
/// with the fields listed at [`OmenDomain::migrate_checkpoint`] left unsaid.
pub const LEGACY_CHECKPOINT_FORMAT_VERSION: i64 = 1;

/// The id of the declared migration from checkpoint format 1 to format 2.
pub const CHECKPOINT_MIGRATION_1_TO_2: &str = "omen:checkpoint:1>2";

/// A declared checkpoint migration (spec 27.4: "A migration shall declare source and target versions. Preserve
/// stable IDs, terminal outcomes, and historical event meanings ... Migrate pending request schemas only when the
/// receiving adapter supports the migration. Validate graph references, reservations, and obligations after
/// migration. Reject an incompatible checkpoint without modifying its source data"; spec 28: "A migration extension
/// shall implement a pure transformation of serialized records").
#[derive(Clone, Copy, Debug)]
pub struct CheckpointMigration {
    pub id: &'static str,
    /// The format the migration reads.
    pub from: i64,
    /// The format it writes.
    pub to: i64,
    /// The pure transformation: a verified checkpoint envelope in format `from` in, the same checkpoint in format
    /// `to` out; the source is not modified.
    pub transform: fn(&Value) -> Result<Value>,
}

/// The migrations this engine declares, in the order they are applied: from format 1 to the current format 2.
pub fn registered_checkpoint_migrations() -> &'static [CheckpointMigration] {
    &[CheckpointMigration { id: CHECKPOINT_MIGRATION_1_TO_2, from: LEGACY_CHECKPOINT_FORMAT_VERSION, to: CHECKPOINT_FORMAT_VERSION, transform: OmenDomain::migrate_format_1_to_2 }]
}

/// The cause recorded when the scheduler binds a role again because the entity bound to it no longer meets the
/// role's requirements and its replacement policy allows a change (spec 11).
pub const REBOUND_UNAVAILABLE: &str = "BINDING_NO_LONGER_HELD";
/// The reason a candidate whose binding search the limit cut short is deferred (spec 11, 22.2; AT-12).
pub const BINDING_SEARCH_LIMIT: &str = "BINDING_SEARCH_LIMIT";

/// Explicit merge rule applied at each frontier (spec 19.2: "Define an explicit merge rule: at one frontier,
/// apply world events in provider sequence, then host inputs in gateway sequence, then deadline evaluation.
/// Record this order").
pub const INPUT_MERGE_RULE: &str = "world_events_provider_seq -> host_inputs_gateway_seq -> deadlines";

/// The reason a node is not a candidate while a `suspends` edge holds a token on it, followed by the tokens.
pub const SUSPENDED: &str = "SUSPENDED";
/// The reason a node is not a candidate when an `excludes` edge keeps it from an outcome, followed by the edge.
pub const EXCLUDED_BY_EDGE: &str = "EXCLUDED_BY_EDGE";

#[derive(Clone, Debug)]
pub struct DomainConfig {
    pub domain_id: String,
    pub world_id: String,
    pub seed: u64,
    /// Runs in an observation-only deployment profile. World-changing requests and host tasks are not dispatched.
    pub observational_profile: bool,
    pub max_binding_search: usize,
    pub max_zero_time_cycles: usize,
    pub max_occurrences_per_epoch: usize,
    /// How an epoch finds its work (spec 9.3, 28). True, the default: a committed event goes to the instances whose
    /// conditions it can reach, through an index by event type and entity, and a round evaluates the candidates
    /// that an event, an input or an outcome made stale, and those that depend on the world or the clock. False:
    /// the reference full scan, every event put to every instance and every node of every running instance
    /// evaluated in every round. Both leave the same state and select the same occurrences (AT-06,
    /// `tests/routing_perf.rs`); the full scan is kept to verify that.
    pub indexed_routing: bool,
    /// The configured rules that classify the validator's non-fatal diagnostics (spec 25.1: "Classify other
    /// diagnostics as warnings or informational findings according to configured rules"). `create_domain` validates
    /// with them, so a code configured as an error refuses the content.
    pub validation: ValidationRules,
    /// The scheduler's score: the weights of the reference terms, the bound on the age term, the range of every
    /// term and what an overflow does (spec 15.1). The default is the score as it was before it was configurable.
    pub score: ScorePolicy,
    /// The narrative budgets the scheduler checks before a selection (spec 15.2 step 6: "Check shared capacity,
    /// exclusion keys, narrative budgets, and reservations"). None by default. `max_occurrences_per_epoch` is the
    /// epoch's own work limit beside them (spec 19.2).
    pub budgets: Vec<NarrativeBudget>,
    /// Issuers authorised to submit inputs to this domain (spec 22.1: "Validate issuer authority").
    /// When empty, any non-empty issuer (or direct `submit_input`) is accepted; when non-empty, an input
    /// without a matching issuer is refused with `NOT_AUTHORISED`.
    pub authorized_issuers: BTreeSet<String>,
    /// Per-adapter issuer allowlists (keys: `"world"`, `"host"`, `"disclosure"`). When configured for a
    /// request's `target_adapter`, only a listed issuer may submit acks, task results, or disclosure
    /// acknowledgments for requests targeting that adapter (`NOT_AUTHORISED`).
    pub adapter_issuers: BTreeMap<String, BTreeSet<String>>,
    /// Optional execution epoch fence enforced on `Provider::submit` (NEXUS §9, OMEN §22.1). When set,
    /// intents without a matching `execution_epoch` are refused with `NOT_AUTHORISED`.
    pub execution_epoch: Option<u64>,
    /// Domain-wide default disposition for late request results (spec 16.2). Overridden by graph or node policy.
    pub late_result_policy: LateResultPolicy,
    /// Explicit policy for archived or replaced definitions when validating invariants and migrating checkpoints
    /// across content pack versions (spec 27.4, spec 30.1 invariant 1). Empty by default (every reference must resolve).
    pub archived_references: ArchivedReferencePolicy,
    /// Configurable operational and retention limits (spec 28). Zero means no limit; the defaults keep what the
    /// engine always did.
    pub limits: RetentionLimits,
    /// When true, host inputs submitted through `submit_input`, `Provider::submit`, and
    /// `NarrativeRunner::submit_narrative_input` are queued into the durable gateway input sequence and merged at the
    /// next `process_epoch` frontier in strict §19.2 order (world events -> host inputs -> deadlines). When false
    /// (default for immediate-commit callers), `enqueue_input` and `core:ingest_external_event` still queue into the
    /// frontier merge order.
    pub defer_host_inputs_to_epoch: bool,
}

/// The diagnostic code of a definition that exceeds a configured static limit, or of a runtime limit reached.
pub const LIMIT_EXCEEDED: &str = "LIMIT_EXCEEDED";

/// What retention has expired or compacted so far (spec 28: expired detail is reported, not fabricated).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExpiredDetail {
    pub selection_traces_expired: u64,
    pub activation_decisions_expired: u64,
    pub journal_events_compacted: u64,
    pub consumed_event_records_expired: u64,
}

/// What a narrative budget is kept for (spec 15.2: "A budget shall define its scope"): one account for the domain,
/// one for each instance of one graph together, or one for each instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BudgetScope {
    Domain,
    Graph(String),
    Instance,
}

/// What a selection spends of a budget (spec 15.2: "cost units"): one unit, or the node's cost (not less than zero).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetUnit {
    Occurrences,
    Cost,
}

/// A narrative budget (spec 15.2: "A budget shall define its scope, replenishment tick, capacity, and cost units. Do
/// not replenish a time-based budget on repeated evaluation at the same logical tick"). Each account has `capacity`
/// units for each period of `replenish_ticks` logical ticks, the periods starting at tick 0 (`0` is one period that
/// is never replenished). A candidate whose selection would spend more than an account of it has left is not
/// selected and is left with `BUDGET_EXHAUSTED: <id>`; it stays eligible, and is selected when its period is
/// replenished. Accounts are part of the domain's state and of its checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NarrativeBudget {
    pub id: String,
    pub scope: BudgetScope,
    pub capacity: i64,
    pub unit: BudgetUnit,
    pub replenish_ticks: Tick,
}

/// The reason a candidate a narrative budget leaves unselected, followed by the budget's id.
pub const BUDGET_EXHAUSTED: &str = "BUDGET_EXHAUSTED";

impl NarrativeBudget {
    /// The first tick of the period `tick` is in.
    fn period(&self, tick: Tick) -> Tick {
        if self.replenish_ticks > 0 { tick - tick.rem_euclid(self.replenish_ticks) } else { 0 }
    }

    fn cost_of(&self, node: &NodeDef) -> i64 {
        match self.unit {
            BudgetUnit::Occurrences => 1,
            BudgetUnit::Cost => node.cost.max(0),
        }
    }

    /// The account of this budget an occurrence of `graph_id` in `instance_id` spends from, if any.
    fn account(&self, instance_id: &str, graph_id: &str) -> Option<String> {
        match &self.scope {
            BudgetScope::Domain => Some(format!("{}|domain", self.id)),
            BudgetScope::Graph(g) => (g == graph_id).then(|| format!("{}|{g}", self.id)),
            BudgetScope::Instance => Some(format!("{}|{instance_id}", self.id)),
        }
    }
}

/// The work an epoch's limit left, kept until the next call (spec 19.1: "If work remains after a budget limit,
/// preserve a deterministic continuation token. A later call shall resume the unfinished epoch before processing a
/// newer frontier"; 27.1: "Include any continuation token and partial epoch progress"). The token names the frontier
/// and the narrative revision the epoch stopped at. A call at that frontier resumes the epoch (`epoch.resumed`); a
/// call at a newer one restarts the unfinished evaluation there and records the restart (`epoch.restarted`; spec
/// 20: "If the snapshot expires, restart the uncommitted evaluation at a new frontier and record the restart"),
/// since the world's snapshot of the old frontier is gone. The work itself is kept either way: the candidates stay
/// eligible and the activations refused for the limit stay pending.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Continuation {
    token: String,
    tick: Tick,
    world_revision: u64,
    world_cursor: u64,
    world_provider_revision: String,
}

/// What a score term outside its range does (spec 15.1: "Clamp or reject overflow according to the numeric
/// configuration"; spec 6: "Reject numeric overflow").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScoreOverflow {
    /// The term is set to the nearest end of its range and the candidate is ranked with it.
    Clamp,
    /// The candidate is not ranked: it is left with `SCORE_OVERFLOW: <term> ...`.
    #[default]
    Reject,
}

/// The configured reference score (spec 15.1: "Use the following reference score with integer terms and configured
/// weights"):
///
/// ```text
/// score = base_priority + urgency_adjustment + obligation_adjustment + context_adjustment + age_adjustment
///       - recurrence_penalty - cost_penalty
/// ```
///
/// Each term is its input times its weight: the node's priority; the urgency escalations, edges and effects have
/// added for the node; the sum of the priorities of the instance's open obligations that the node can dispose of
/// (an outcome or start effect `dispose_obligation`, or a `resolves` edge from it); minus the soft penalties of the
/// constraints that hold; the logical ticks the candidate has waited, at most `max_age_ticks` (spec 15.2: "Age
/// adjustment shall be bounded"); the node's earlier selections in the instance; the node's cost. Every term lies in
/// `-term_limit..=term_limit` (spec 15.1: "Define the range and maximum value of every term"); one outside it is
/// clamped or the candidate refused, by `overflow`. `term_limit` is at most `i64::MAX / 8`, so the seven terms add
/// without overflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScorePolicy {
    pub base_priority_weight: i64,
    pub urgency_weight: i64,
    pub obligation_weight: i64,
    pub context_weight: i64,
    pub age_weight: i64,
    /// Per earlier selection of the node in the instance.
    pub recurrence_weight: i64,
    pub cost_weight: i64,
    pub max_age_ticks: Tick,
    pub term_limit: i64,
    pub overflow: ScoreOverflow,
}

impl Default for ScorePolicy {
    fn default() -> Self {
        ScorePolicy {
            base_priority_weight: 1,
            urgency_weight: 1,
            obligation_weight: 1,
            context_weight: 1,
            age_weight: 0,
            recurrence_weight: 10,
            cost_weight: 1,
            max_age_ticks: 100,
            term_limit: 1_000_000_000_000,
            overflow: ScoreOverflow::Reject,
        }
    }
}

/// The reason a candidate a term of whose score is outside its range is refused under `ScoreOverflow::Reject`.
pub const SCORE_OVERFLOW: &str = "SCORE_OVERFLOW";

impl ScorePolicy {
    /// The largest `term_limit` a domain takes: seven terms at most this large add without overflow.
    pub const MAX_TERM_LIMIT: i64 = i64::MAX / 8;

    fn check(&self) -> Result<()> {
        if self.term_limit <= 0 || self.term_limit > Self::MAX_TERM_LIMIT || self.max_age_ticks < 0 {
            return Err(NexusError::new(
                ErrorCode::InvalidSchema,
                format!("score policy: term_limit must be in 1..={} and max_age_ticks not negative", Self::MAX_TERM_LIMIT),
            ));
        }
        Ok(())
    }

    /// One term: `input` times `weight`, in range, clamped, or the reason the candidate is refused.
    pub(crate) fn term(&self, name: &str, input: i64, weight: i64) -> std::result::Result<i64, String> {
        let v = i128::from(input) * i128::from(weight);
        let limit = i128::from(self.term_limit);
        if (-limit..=limit).contains(&v) {
            return Ok(v as i64);
        }
        match self.overflow {
            ScoreOverflow::Clamp => Ok(v.clamp(-limit, limit) as i64),
            ScoreOverflow::Reject => Err(format!("{SCORE_OVERFLOW}: {name} {v} is outside -{0}..={0}", self.term_limit)),
        }
    }
}

/// The severity of each non-fatal diagnostic code, by configuration (spec 25.1). A code not named takes its default
/// severity; the values are `"error"`, `"warning"` and `"info"`. The codes it classifies:
///
/// - `NOTHING_DECLARED` (default `warning`): an obligation whose deadline neither a declared disposition nor an
///   escalation step due by then answers (spec 17: "An expired deadline shall trigger escalation or a declared
///   disposition; it shall not silently close an obligation"; 25.1 step 9).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValidationRules {
    pub severities: BTreeMap<String, String>,
}

impl ValidationRules {
    fn severity(&self, code: &str, default: &str) -> String {
        self.severities.get(code).cloned().unwrap_or_else(|| default.to_string())
    }
}

impl DomainConfig {
    pub fn new(domain_id: &str, world_id: &str, seed: u64) -> Self {
        DomainConfig {
            domain_id: domain_id.into(),
            world_id: world_id.into(),
            seed,
            observational_profile: false,
            max_binding_search: 256,
            max_zero_time_cycles: 16,
            max_occurrences_per_epoch: 64,
            indexed_routing: true,
            validation: ValidationRules::default(),
            score: ScorePolicy::default(),
            budgets: Vec::new(),
            authorized_issuers: BTreeSet::new(),
            adapter_issuers: BTreeMap::new(),
            execution_epoch: None,
            late_result_policy: LateResultPolicy::JournalOnly,
            archived_references: ArchivedReferencePolicy::default(),
            limits: RetentionLimits::default(),
            defer_host_inputs_to_epoch: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationDiagnostic {
    pub definition_id: String,
    pub severity: String, // "error" | "warning"
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationReport {
    pub valid: bool,
    pub manifest_hash: String,
    pub diagnostics: Vec<ValidationDiagnostic>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateStatus {
    Eligible,
    Blocked,
    Unknown,
    Deferred,
    Exhausted,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateExplanation {
    pub instance_id: String,
    pub node_id: String,
    pub status: CandidateStatus,
    pub eval: EvalResult,
    pub reason: String,
    pub bindings: BTreeMap<String, Vec<String>>,
    /// For each dynamic role the node has and could fill: who was eligible, who was rejected and why, and who the
    /// fixed-order default binds. A query puts no choice to the host (AT-41).
    pub roles: Vec<RoleChoice>,
    /// For a deferred candidate, the exclusion keys of the node that are held, each with the occurrence that
    /// holds it (spec 24.1: "exclusion owners").
    pub exclusion_owners: Vec<(String, String)>,
    /// Whether the binding search was complete. A search the limit cut short reports `BINDING_SEARCH_LIMIT` with
    /// status unknown: it has not shown that no one can fill the roles (spec 11, AT-12).
    pub search_complete: bool,
}

/// The terms of a candidate's score, by the names of spec 15.1 ("Record the term values for each ranked
/// candidate"), each weighted and in range as the domain's [`ScorePolicy`] says: `score = base_priority +
/// urgency_adjustment + obligation_adjustment + context_adjustment + age_adjustment - recurrence_penalty -
/// cost_penalty`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScoreTerms {
    pub base_priority: i64,
    pub urgency_adjustment: i64,
    pub obligation_adjustment: i64,
    pub context_adjustment: i64,
    pub age_adjustment: i64,
    pub recurrence_penalty: i64,
    pub cost_penalty: i64,
}

impl ScoreTerms {
    /// The sum. Every term is within the policy's `term_limit`, at most `i64::MAX / 8`, so it does not overflow.
    pub fn score(&self) -> i64 {
        self.base_priority + self.urgency_adjustment + self.obligation_adjustment + self.context_adjustment + self.age_adjustment - self.recurrence_penalty - self.cost_penalty
    }
}

/// One candidate of a round, as it was ranked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedCandidate {
    pub instance_id: String,
    pub node_id: String,
    pub score: i64,
    pub terms: ScoreTerms,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionExplanation {
    pub occurrence_id: String,
    pub node_id: String,
    pub score: i64,
    pub alternatives_evaluated: usize,
    /// The candidates of the round this selection was made in, in ranking order: descending score, then
    /// instance, then node (spec 15.2 step 5; 24.2: "evaluated alternatives, score terms, ranking order").
    pub ranking: Vec<RankedCandidate>,
    /// The exclusion keys the selection reserved (spec 24.2: "reservation decisions").
    pub reserved: Vec<String>,
    /// How many occurrences the epoch had selected before this one (spec 24.2: "budget use").
    pub budget_used: usize,
    /// The nodes the round did not make candidates, as `(node, reason)`.
    pub deferred_reasons: DeferredReasons,
    /// What was put for the occurrence's roles: the eligible alternatives in the order offered, the rejected
    /// entities and their reasons, who was taken and on whose word (spec 11.1 steps 7 and 8, 23).
    pub roles: Vec<RoleChoice>,
    /// What the selection spent of the narrative budgets: `(account, used after it, capacity)` (spec 24.2: "budget
    /// use").
    pub budgets: Vec<(String, i64, i64)>,
}

/// Explainable trace record for one declared graph-trigger activation evaluation (OM-01.T1–T3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivationDecision {
    pub tick: Tick,
    pub graph_id: String,
    pub trigger_id: String,
    pub event_id: Option<String>,
    pub dedup_key: String,
    pub context: BTreeMap<nexus::Text, Value>,
    pub activated: bool,
    pub instance_id: Option<String>,
    pub reason: String,
}

// The traces in a checkpoint (spec 23: "Record condition results, assignment alternatives, score components, hard
// constraint results, reservation outcomes, selected policy"; 27.1). They are diagnostics, not semantic state: they are
// carried in the checkpoint body beside the journal and are in no state hash (spec 6).

fn trace_list<T>(v: &Value, key: &str, item: impl Fn(&Value) -> Result<T>) -> Result<Vec<T>> {
    req(v, key)?.as_list().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("trace field {key:?} must be a list")))?.iter().map(item).collect()
}

fn trace_usize(v: &Value, key: &str) -> Result<usize> {
    usize::try_from(req_int(v, key)?).map_err(|_| NexusError::new(ErrorCode::InvalidSchema, format!("trace field {key:?} must not be negative")))
}

impl ScoreTerms {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("base_priority", self.base_priority.into()),
            ("urgency_adjustment", self.urgency_adjustment.into()),
            ("obligation_adjustment", self.obligation_adjustment.into()),
            ("context_adjustment", self.context_adjustment.into()),
            ("age_adjustment", self.age_adjustment.into()),
            ("recurrence_penalty", self.recurrence_penalty.into()),
            ("cost_penalty", self.cost_penalty.into()),
        ])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        Ok(ScoreTerms {
            base_priority: req_int(v, "base_priority")?,
            urgency_adjustment: req_int(v, "urgency_adjustment")?,
            obligation_adjustment: req_int(v, "obligation_adjustment")?,
            context_adjustment: req_int(v, "context_adjustment")?,
            age_adjustment: req_int(v, "age_adjustment")?,
            recurrence_penalty: req_int(v, "recurrence_penalty")?,
            cost_penalty: req_int(v, "cost_penalty")?,
        })
    }
}

impl SelectionExplanation {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("occurrence_id", self.occurrence_id.as_str().into()),
            ("node_id", self.node_id.as_str().into()),
            ("score", self.score.into()),
            ("alternatives_evaluated", (self.alternatives_evaluated as i64).into()),
            (
                "ranking",
                Value::List(
                    self.ranking
                        .iter()
                        .map(|c| Value::map([("instance_id", c.instance_id.as_str().into()), ("node_id", c.node_id.as_str().into()), ("score", c.score.into()), ("terms", c.terms.to_value())]))
                        .collect(),
                ),
            ),
            ("reserved", Value::List(self.reserved.iter().map(|k| k.as_str().into()).collect())),
            ("budget_used", (self.budget_used as i64).into()),
            ("deferred_reasons", Value::List(self.deferred_reasons.iter().map(|(node, reason)| Value::List(vec![node.into(), reason.into()])).collect())),
            ("roles", Value::List(self.roles.iter().map(RoleChoice::to_value).collect())),
            ("budgets", Value::List(self.budgets.iter().map(|(a, u, c)| Value::List(vec![a.as_str().into(), (*u).into(), (*c).into()])).collect())),
        ])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let pair = |x: &Value| -> Result<(String, String)> {
            match x.as_list() {
                Some([a, b]) => Ok((a.as_str().unwrap_or_default().to_string(), b.as_str().unwrap_or_default().to_string())),
                _ => Err(NexusError::new(ErrorCode::InvalidSchema, "a deferred reason is a pair of node and reason")),
            }
        };
        Ok(SelectionExplanation {
            occurrence_id: req_str(v, "occurrence_id")?,
            node_id: req_str(v, "node_id")?,
            score: req_int(v, "score")?,
            alternatives_evaluated: trace_usize(v, "alternatives_evaluated")?,
            ranking: trace_list(v, "ranking", |c| {
                Ok(RankedCandidate { instance_id: req_str(c, "instance_id")?, node_id: req_str(c, "node_id")?, score: req_int(c, "score")?, terms: ScoreTerms::from_value(req(c, "terms")?)? })
            })?,
            reserved: trace_list(v, "reserved", |k| k.as_str().map(str::to_string).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "a reserved key is a string")))?,
            budget_used: trace_usize(v, "budget_used")?,
            deferred_reasons: DeferredReasons::from(trace_list(v, "deferred_reasons", pair)?),
            roles: trace_list(v, "roles", RoleChoice::from_value)?,
            budgets: trace_list(v, "budgets", |x| match x.as_list() {
                Some([Value::Str(a), Value::Int(u), Value::Int(c)]) => Ok((a.to_string(), *u, *c)),
                _ => Err(NexusError::new(ErrorCode::InvalidSchema, "a budget use is [account, used, capacity]")),
            })?,
        })
    }
}

impl ActivationDecision {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("tick", self.tick.into()),
            ("graph_id", self.graph_id.as_str().into()),
            ("trigger_id", self.trigger_id.as_str().into()),
            ("event_id", self.event_id.as_deref().map_or(Value::Null, Value::from)),
            ("dedup_key", self.dedup_key.as_str().into()),
            ("context", Value::Map(self.context.clone().into())),
            ("activated", self.activated.into()),
            ("instance_id", self.instance_id.as_deref().map_or(Value::Null, Value::from)),
            ("reason", self.reason.as_str().into()),
        ])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let opt = |key: &str| -> Result<Option<String>> {
            match v.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Str(s)) => Ok(Some(s.to_string())),
                Some(_) => Err(NexusError::new(ErrorCode::InvalidSchema, format!("activation field {key:?} must be a string or null"))),
            }
        };
        Ok(ActivationDecision {
            tick: req_int(v, "tick")?,
            graph_id: req_str(v, "graph_id")?,
            trigger_id: req_str(v, "trigger_id")?,
            event_id: opt("event_id")?,
            dedup_key: req_str(v, "dedup_key")?,
            context: match req(v, "context")? {
                Value::Map(m) => m.clone().into_inner(),
                _ => return Err(NexusError::new(ErrorCode::InvalidSchema, "activation field \"context\" must be a map")),
            },
            activated: req(v, "activated")?.as_bool().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "activation field \"activated\" must be a boolean"))?,
            instance_id: opt("instance_id")?,
            reason: req_str(v, "reason")?,
        })
    }
}

/// Reachability classification (spec 25.2, AT-36).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReachabilityClass {
    StructurallyUnreachable,
    ProvenUnreachable,
    WitnessedReachable,
    NotObserved,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReachabilityReport {
    pub target_node: String,
    pub classification: ReachabilityClass,
    pub witness_path: Vec<String>,
    pub states_explored: usize,
}

/// The deferred nodes a selection's trace records (spec 15.2 step 8; 24.1): `(node, reason)` for each node the round
/// had left unselected when it selected. A trace made by a selection shares the list the domain held then and
/// writes nothing out; one read from a checkpoint, or filtered for an observer, holds its own pairs.
#[derive(Clone)]
pub struct DeferredReasons(Reasons);

#[derive(Clone)]
enum Reasons {
    Listed(Deferred),
    Own(Vec<(String, String)>),
}

impl DeferredReasons {
    pub fn iter(&self) -> Box<dyn Iterator<Item = (&str, &str)> + '_> {
        match &self.0 {
            Reasons::Listed(list) => Box::new(list.iter().map(|(_, node, reason)| (node.as_str(), reason.as_str()))),
            Reasons::Own(pairs) => Box::new(pairs.iter().map(|(node, reason)| (node.as_str(), reason.as_str()))),
        }
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Reasons::Listed(list) => list.len(),
            Reasons::Own(pairs) => pairs.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn to_vec(&self) -> Vec<(String, String)> {
        self.iter().map(|(node, reason)| (node.to_string(), reason.to_string())).collect()
    }

    /// Keeps the pairs `keep` passes.
    pub fn retain(&mut self, keep: impl FnMut(&(String, String)) -> bool) {
        let mut pairs = self.to_vec();
        pairs.retain(keep);
        self.0 = Reasons::Own(pairs);
    }
}

impl Default for DeferredReasons {
    fn default() -> Self {
        DeferredReasons(Reasons::Own(Vec::new()))
    }
}

impl From<Vec<(String, String)>> for DeferredReasons {
    fn from(pairs: Vec<(String, String)>) -> Self {
        DeferredReasons(Reasons::Own(pairs))
    }
}

impl std::fmt::Debug for DeferredReasons {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl PartialEq for DeferredReasons {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for DeferredReasons {}

/// What an epoch left unselected (spec 15.2 step 8): `(instance, node, reason)` for each node of each running
/// instance the scheduler has evaluated and not selected, in instance and node order. Read as a list: `iter`,
/// `len`, an index, a comparison with a `Vec`. An instance's part is shared with the domain until one of its
/// reasons changes, so an epoch does not write the whole list again.
#[derive(Clone, Default)]
pub struct Deferred {
    parts: Option<std::sync::Arc<crate::routing::Listed>>,
    len: usize,
}

impl Deferred {
    pub fn iter(&self) -> impl Iterator<Item = &(String, String, String)> + '_ {
        self.parts.iter().flat_map(|part| part.iter())
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn to_vec(&self) -> Vec<(String, String, String)> {
        self.iter().cloned().collect()
    }

    /// The entries `keep` passes by instance and node, as `{instance_id, node_id, reason}`. An entry is written out
    /// once, however many epochs report it.
    pub(crate) fn values(&self, keep: impl Fn(&str, &str) -> bool) -> Vec<Value> {
        self.parts.iter().flat_map(|part| part.entries()).filter(|((i, n, _), _)| keep(i, n)).map(|(_, v)| v.clone()).collect()
    }
}

impl std::ops::Index<usize> for Deferred {
    type Output = (String, String, String);

    fn index(&self, at: usize) -> &Self::Output {
        self.iter().nth(at).expect("an entry of the list")
    }
}

impl<'a> IntoIterator for &'a Deferred {
    type Item = &'a (String, String, String);
    type IntoIter = Box<dyn Iterator<Item = &'a (String, String, String)> + 'a>;

    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

impl std::fmt::Debug for Deferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl PartialEq for Deferred {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.iter().eq(other.iter())
    }
}

impl Eq for Deferred {}

impl PartialEq<Vec<(String, String, String)>> for Deferred {
    fn eq(&self, other: &Vec<(String, String, String)>) -> bool {
        self.len == other.len() && self.iter().eq(other.iter())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpochResult {
    pub tick: Tick,
    pub revision: u64,
    pub events_processed: usize,
    pub occurrences_selected: usize,
    pub requests_created: usize,
    /// A candidate that could have been selected was left because the epoch's limit was reached (spec 19.2). It
    /// is in `deferred` as `WORK_LIMIT_REACHED` and stays eligible for the next epoch.
    pub work_limit_reached: bool,
    pub history_gap: bool,
    /// Every node of every running instance that the epoch left unselected, as `(instance, node, reason)` in
    /// instance and node order, with the reason at this frontier (spec 15.2 step 8: "Record deferred candidates
    /// and the exact reason for deferral"): `REPEAT_EXHAUSTED`, `DEPENDENCY_BLOCKED`, `BINDING_UNAVAILABLE: ..`
    /// (a role nobody would fill), `ELIGIBILITY_FALSE`, `ELIGIBILITY_UNKNOWN`, the reason code of a hard
    /// constraint, `EXCLUSION_RESERVED` (another occurrence holds one of its exclusion keys) or
    /// `WORK_LIMIT_REACHED` (it could have been selected and the epoch's limit was reached).
    pub deferred: Deferred,
    /// The continuation token when the epoch's limit left work (spec 19.1), `None` when it left none.
    pub continuation: Option<String>,
    /// The declared §19.2 frontier merge rule applied during this epoch.
    pub merge_rule: String,
    /// Durable gateway input sequences merged at this frontier (after world events, before deadlines).
    pub merged_gateway_sequences: Vec<u64>,
}

/// What the most recent epoch examined (spec 28: "evaluated predicate count"; "Verify that indexed evaluation
/// reduces unnecessary evaluations relative to a full scan"). A measure, not state: it is in no checkpoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EpochWork {
    /// How many times a committed event was put to an instance.
    pub routing_checks: usize,
    /// How many node candidates were evaluated, over the epoch's rounds.
    pub nodes_evaluated: usize,
    /// How many predicate leaves those evaluations read (eligibility and constraints).
    pub predicates_evaluated: usize,
}

#[derive(Clone, Debug)]
struct StoredInputReceipt {
    payload_hash: String,
    receipt: Receipt,
}

/// Durable gateway-queued host input awaiting frontier merge in `process_epoch` (spec 19.2, 22.1).
#[derive(Clone, Debug, PartialEq, Eq)]
struct QueuedGatewayInput {
    gateway_sequence: u64,
    command_id: String,
    input_type: String,
    issuer_id: Option<String>,
    payload: Value,
    payload_hash: String,
}

impl QueuedGatewayInput {
    fn to_value(&self) -> Value {
        Value::map([
            ("gateway_sequence", (self.gateway_sequence as i64).into()),
            ("command_id", self.command_id.as_str().into()),
            ("input_type", self.input_type.as_str().into()),
            ("issuer_id", self.issuer_id.as_deref().map_or(Value::Null, Value::from)),
            ("payload", self.payload.clone()),
            ("payload_hash", self.payload_hash.as_str().into()),
        ])
    }

    fn from_value(v: &Value) -> Result<Self> {
        let seq = u64::try_from(req_int(v, "gateway_sequence")?)
            .map_err(|_| NexusError::new(ErrorCode::InvalidSchema, "queued input gateway_sequence out of range"))?;
        let issuer_id = match v.get("issuer_id") {
            None | Some(Value::Null) => None,
            Some(Value::Str(s)) => Some(s.to_string()),
            Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "queued input issuer_id must be a string or null")),
        };
        Ok(QueuedGatewayInput {
            gateway_sequence: seq,
            command_id: req_str(v, "command_id")?,
            input_type: req_str(v, "input_type")?,
            issuer_id,
            payload: req(v, "payload")?.clone(),
            payload_hash: req_str(v, "payload_hash")?,
        })
    }
}

impl StoredInputReceipt {
    fn to_value(&self) -> Value {
        Value::map([("payload_hash", self.payload_hash.as_str().into()), ("receipt", self.receipt.to_value())])
    }

    fn from_value(v: &Value) -> Result<Self> {
        Ok(StoredInputReceipt { payload_hash: req_str(v, "payload_hash")?, receipt: Receipt::from_value(req(v, "receipt")?)? })
    }
}

/// Which instances an epoch's housekeeping looks at (spec 9.3, 19.1): derived from the instances, not state. An
/// instance is looked at when its row or one of its requests has been written since it last was, when a deadline or
/// an escalation of it falls due, or while it waits on a condition that reads the world or the clock, which the
/// domain is not told has changed. Nothing else is read.
#[derive(Clone, Default)]
struct Attention {
    /// Rows written in an epoch after its housekeeping: looked at by the next.
    carry: Vec<u32>,
    /// Tick -> the rows with something that falls due at it: an occurrence's deadline, an obligation's deadline, an
    /// escalation step.
    due: BTreeMap<Tick, Vec<u32>>,
    /// Row -> the tick it is filed under in `due`.
    filed: nexus::KeyMap<u32, Tick>,
    /// The rows with an occurrence or an open obligation waiting on a condition that reads the world or the clock,
    /// in row order.
    outside: Vec<u32>,
}

/// A candidate of a round: the instance's row, the node's row in its graph, and what selecting it needs.
struct Candidate {
    score: i64,
    at: u32,
    node: u16,
    bindings: Bound,
    keys: Vec<String>,
    roles: Vec<RoleChoice>,
    terms: ScoreTerms,
}

/// Takes the next event of the run `kind` of `inst` into its records, `following` becoming the run's next; the run
/// ends with its last.
fn take_paged_text(inst: &mut GraphInstance, kind: &str, following: Option<crate::state::MatchedEvent>) {
    let Some(run) = inst.paged_events.get_mut(kind) else { return };
    let taken = match following {
        Some(next) if run.count > 1 => {
            run.count -= 1;
            std::mem::replace(&mut run.next, next)
        }
        _ => match inst.paged_events.remove(kind) {
            Some(run) => run.next,
            None => return,
        },
    };
    inst.matched_events.push(taken);
}

/// What the scheduler finds for one node of one instance at a frontier.
enum NodeVerdict {
    /// Eligible, with a valid provisional binding set (spec 4, "Candidate") and the terms of its score.
    Candidate { terms: ScoreTerms, bindings: BTreeMap<String, Vec<String>>, roles: Vec<RoleChoice>, keys: Vec<String> },
    /// Not a candidate, or one that cannot be selected now: the reason code.
    Left(String),
}

/// The Conditional Narrative Graph runtime domain (spec 5, 19, 22).
pub struct OmenDomain {
    pub cfg: DomainConfig,
    /// The content the domain runs, shared by every copy of the domain.
    pub content: Shared<ContentPack>,
    pub tick: Tick,
    pub revision: u64,
    pub world_cursor: u64,
    /// Last committed world provider revision observed in an epoch (spec 16 "expected provider revision").
    world_revision: Option<String>,
    /// World provider instance id when distinct from `cfg.world_id` (spec 6 external reference).
    world_provider_id: Option<String>,
    /// Epoch rollback shares unchanged instance rows and request and receipt pages (spec 20, 28).
    pub instances: InstanceTable,
    /// What NEXUS's typed form reads a world event by: the schemas of the event types, declared or met.
    schemas: std::sync::Arc<nexus::Schemas>,
    pub outbox: Outbox,
    /// Shared exclusion reservations: exclusion_key -> occurrence_id (AT-09).
    pub reservations: Reservations,
    /// World holds this domain asked for, by hold id: `(instance, role, entity)`. Released when the instance ends
    /// or the role is rebound.
    pub holds: BTreeMap<String, (String, String, String)>,
    pub journal: Vec<NarrativeEvent>,
    input_receipts: InputReceipts,
    /// Monotonically increasing durable gateway input sequence (spec 19.2).
    gateway_input_seq: u64,
    /// Host inputs and ingested external events queued in gateway sequence for the next frontier merge.
    pending_gateway_inputs: Vec<QueuedGatewayInput>,
    selection_traces: SelectionTraces,
    activation_trace: Vec<ActivationDecision>,
    trigger_dedup_events: TriggerDedup,
    trigger_counts: BTreeMap<String, u32>,
    trigger_last_tick: BTreeMap<String, Tick>,
    /// `graph|trigger` -> the last decision made for a trigger on a world condition alone. The state change such
    /// a trigger answers is its condition becoming true: while the last decision was made on a true condition, the
    /// condition staying true is no new change.
    trigger_condition_last: BTreeMap<String, String>,
    /// The activations an epoch's budget refused, as `(graph, trigger, event)`: made by a later epoch (spec 19.2:
    /// "preserve pending work").
    trigger_backlog: Vec<(String, String, nexus::Event)>,
    /// Derived from the content and the instances; see `crate::routing`.
    event_index: EventIndex,
    /// Derived from the instances: which of them the epoch's housekeeping looks at.
    attention: Attention,
    last_epoch_work: EpochWork,
    /// Presentation preference for the NEXUS runner, outside persisted narrative state.
    report_deferred: bool,
    /// Narrative budget account -> (the first tick of its period, what it has spent in it).
    budget_use: BTreeMap<String, (Tick, i64)>,
    continuation: Option<Continuation>,
    next_id: u64,
    next_event_seq: u64,
    /// When true, this domain is an isolated counterfactual analysis branch (AT-38).
    pub analysis_mode: bool,
    /// Optional active execution epoch fence enforced on `Provider::submit`.
    pub execution_epoch: Option<u64>,
    /// What retention has expired or compacted (reported by `expired_detail_report`, in the checkpoint).
    expired: ExpiredDetail,
    /// While an epoch may still be taken back: the two logs as they were before its retention shortened them.
    unshortened: Option<UnshortenedLogs>,
    /// Whoever answers the domain's choices (spec 11; rule 3; D5). With none, every choice takes its fixed-order
    /// default. A host's point is live-side state: a clone (an analysis branch) has none.
    decision_point: Option<Box<dyn DecisionPoint>>,
}

impl Clone for OmenDomain {
    fn clone(&self) -> Self {
        OmenDomain {
            cfg: self.cfg.clone(),
            content: self.content.clone(),
            tick: self.tick,
            revision: self.revision,
            world_cursor: self.world_cursor,
            world_revision: self.world_revision.clone(),
            world_provider_id: self.world_provider_id.clone(),
            instances: self.instances.clone(),
            schemas: self.schemas.clone(),
            outbox: self.outbox.clone(),
            reservations: self.reservations.clone(),
            holds: self.holds.clone(),
            journal: self.journal.clone(),
            input_receipts: self.input_receipts.clone(),
            gateway_input_seq: self.gateway_input_seq,
            pending_gateway_inputs: self.pending_gateway_inputs.clone(),
            selection_traces: self.selection_traces.clone(),
            activation_trace: self.activation_trace.clone(),
            trigger_dedup_events: self.trigger_dedup_events.clone(),
            trigger_counts: self.trigger_counts.clone(),
            trigger_last_tick: self.trigger_last_tick.clone(),
            trigger_condition_last: self.trigger_condition_last.clone(),
            trigger_backlog: self.trigger_backlog.clone(),
            event_index: self.event_index.clone(),
            attention: self.attention.clone(),
            last_epoch_work: self.last_epoch_work,
            report_deferred: self.report_deferred,
            budget_use: self.budget_use.clone(),
            continuation: self.continuation.clone(),
            next_id: self.next_id,
            next_event_seq: self.next_event_seq,
            analysis_mode: self.analysis_mode,
            execution_epoch: self.execution_epoch,
            expired: self.expired,
            unshortened: None,
            decision_point: None,
        }
    }
}

/// The journal and the activation trace as they were before the retention of an epoch shortened them, when it did.
#[derive(Default)]
struct UnshortenedLogs {
    journal: Option<Vec<NarrativeEvent>>,
    activation_trace: Option<Vec<ActivationDecision>>,
}

/// What an epoch goes back to when it is taken back (spec 20: "restart the uncommitted evaluation at a new frontier"):
/// the domain as the epoch found it. The two logs an epoch only adds to are not copied: their lengths are kept.
struct EpochBackup {
    domain: OmenDomain,
    journal_len: usize,
    activation_len: usize,
}

impl OmenDomain {
    /// Keeps what the coming epoch may have to go back to.
    fn back_up(&mut self) -> EpochBackup {
        let (journal, trace) = (std::mem::take(&mut self.journal), std::mem::take(&mut self.activation_trace));
        // What is derived from the instances is not kept: an epoch taken back builds it again.
        let (index, attention) = (std::mem::take(&mut self.event_index), std::mem::take(&mut self.attention));
        let backup = EpochBackup { domain: self.clone(), journal_len: journal.len(), activation_len: trace.len() };
        (self.event_index, self.attention) = (index, attention);
        (self.journal, self.activation_trace) = (journal, trace);
        self.unshortened = Some(UnshortenedLogs::default());
        backup
    }

    /// Takes the epoch back: the domain is as [`Self::back_up`] found it, with the decision point the host gave it.
    fn take_back(&mut self, backup: EpochBackup) {
        let kept = self.unshortened.take().unwrap_or_default();
        let mut journal = kept.journal.unwrap_or_else(|| std::mem::take(&mut self.journal));
        let mut trace = kept.activation_trace.unwrap_or_else(|| std::mem::take(&mut self.activation_trace));
        journal.truncate(backup.journal_len);
        trace.truncate(backup.activation_len);
        let decision_point = self.decision_point.take();
        *self = OmenDomain { journal, activation_trace: trace, decision_point, ..backup.domain };
        // Every candidate is stale and every instance is looked at: what the epoch taken back had found is not kept.
        self.rebuild_index();
    }
}

impl OmenDomain {
    fn constraint_pairs_conflict(left: &CondExpr, right: &CondExpr) -> bool {
        match (left, right) {
            (CondExpr::Not(a), b) => a.as_ref() == b,
            (a, CondExpr::Not(b)) => a == b.as_ref(),
            (CondExpr::All(a), CondExpr::All(b)) => {
                a.iter().any(|left_item| b.iter().any(|right_item| Self::constraint_pairs_conflict(left_item, right_item)))
            }
            _ => false,
        }
    }

    /// Static content pack validation (spec 25.1, AT-01, AT-02, AT-35), with the default rules for the severity of
    /// the non-fatal diagnostics.
    pub fn validate_content(pack: &ContentPack) -> ValidationReport {
        Self::validate_content_with(pack, &ValidationRules::default())
    }

    /// Static content pack validation, the non-fatal diagnostics classified by `rules` (spec 25.1: "Reject a graph
    /// when validation identifies a fatal schema or dependency error. Classify other diagnostics as warnings or
    /// informational findings according to configured rules").
    pub fn validate_content_with(pack: &ContentPack, rules: &ValidationRules) -> ValidationReport {
        Self::validate_content_with_limits(pack, rules, &RetentionLimits::default())
    }

    /// Static validation with the configured limits (spec 28: "Reject definitions that exceed static limits"): a
    /// graph with more nodes than `max_nodes_per_graph`, a condition deeper than `max_predicate_depth`, a role set
    /// whose binding combinations exceed `max_binding_combinations`, or a dependency chain deeper than
    /// `max_causal_depth` is an error (`LIMIT_EXCEEDED`).
    pub fn validate_content_with_limits(pack: &ContentPack, rules: &ValidationRules, limits: &RetentionLimits) -> ValidationReport {
        let mut diagnostics = Vec::new();
        for (gid, g) in &pack.graphs {
            if limits.max_nodes_per_graph > 0 && g.nodes.len() > limits.max_nodes_per_graph {
                diagnostics.push(ValidationDiagnostic {
                    definition_id: gid.clone(),
                    severity: "error".into(),
                    code: LIMIT_EXCEEDED.into(),
                    message: format!("graph {gid} has {} nodes, over the limit of {} nodes per graph", g.nodes.len(), limits.max_nodes_per_graph),
                });
            }
            fn depth(c: &crate::logic::CondExpr) -> usize {
                use crate::logic::CondExpr;
                match c {
                    CondExpr::All(args) | CondExpr::Any(args) => 1 + args.iter().map(depth).max().unwrap_or(0),
                    CondExpr::Not(inner) => 1 + depth(inner),
                    _ => 1,
                }
            }
            let check_depth = |def_id: String, cond: &crate::logic::CondExpr, diagnostics: &mut Vec<ValidationDiagnostic>| {
                let d = depth(cond);
                if limits.max_predicate_depth > 0 && d > limits.max_predicate_depth {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: def_id,
                        severity: "error".into(),
                        code: LIMIT_EXCEEDED.into(),
                        message: format!("condition has depth {d}, over the limit of {} predicate depth", limits.max_predicate_depth),
                    });
                }
            };
            check_depth(gid.clone(), &g.completion_condition, &mut diagnostics);
            for c in &g.constraints {
                check_depth(c.id.clone(), &c.condition, &mut diagnostics);
            }
            for (nid, n) in &g.nodes {
                check_depth(nid.clone(), &n.eligibility, &mut diagnostics);
                if let Some(inv) = &n.invalidation {
                    check_depth(nid.clone(), &inv.when, &mut diagnostics);
                }
                for o in &n.outcomes {
                    check_depth(format!("{nid}/{}", o.id), &o.when, &mut diagnostics);
                }
                // Binding combinations: the product of each role's maximum cardinality, an upper bound on the
                // assignments the search may have to enumerate.
                if limits.max_binding_combinations > 0 {
                    let mut combos: u128 = 1;
                    let mut over = false;
                    for r in &n.roles {
                        if let Some(rd) = g.roles.get(r) {
                            combos = combos.saturating_mul(rd.max_cardinality.max(1) as u128);
                            if combos > limits.max_binding_combinations as u128 {
                                over = true;
                                break;
                            }
                        }
                    }
                    if over {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: nid.clone(),
                            severity: "error".into(),
                            code: LIMIT_EXCEEDED.into(),
                            message: format!("node {nid} binds roles with more than {} binding combinations", limits.max_binding_combinations),
                        });
                    }
                }
            }
            for t in &g.activation_triggers {
                if let Some(cond) = &t.condition {
                    check_depth(t.id.clone(), cond, &mut diagnostics);
                }
            }
            for (oid, rcs) in &g.obligation_resolution_conditions {
                for rc in rcs {
                    check_depth(oid.clone(), &rc.when, &mut diagnostics);
                }
            }
            // Causal depth: the longest chain of requires/enables edges (the depth a source outcome can cause).
            if limits.max_causal_depth > 0 && !g.edges.is_empty() {
                let mut depth_of: BTreeMap<&str, usize> = BTreeMap::new();
                for _ in 0..=g.nodes.len() {
                    let mut changed = false;
                    for e in g.edges.iter().filter(|e| matches!(e.kind, EdgeKind::Requires | EdgeKind::Enables)) {
                        let d = depth_of.get(e.source_node.as_str()).copied().unwrap_or(0) + 1;
                        if d > depth_of.get(e.target_node.as_str()).copied().unwrap_or(0) {
                            depth_of.insert(e.target_node.as_str(), d);
                            changed = true;
                        }
                    }
                    if !changed {
                        break;
                    }
                }
                if let Some((node, d)) = depth_of.iter().find(|(_, d)| **d > limits.max_causal_depth) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: (*node).to_string(),
                        severity: "error".into(),
                        code: LIMIT_EXCEEDED.into(),
                        message: format!("node {node} sits at causal depth {d}, over the limit of {} causal depth", limits.max_causal_depth),
                    });
                }
            }
        }
        if !ContentPack::is_valid_id(&pack.pack_id) {
            diagnostics.push(ValidationDiagnostic {
                definition_id: pack.pack_id.clone(),
                severity: "error".into(),
                code: "INVALID_SCHEMA".into(),
                message: "pack_id must be a qualified identifier".into(),
            });
        }
        for (gid, g) in &pack.graphs {
            if !ContentPack::is_valid_id(gid) {
                diagnostics.push(ValidationDiagnostic {
                    definition_id: gid.clone(),
                    severity: "error".into(),
                    code: "INVALID_SCHEMA".into(),
                    message: "graph id must be qualified".into(),
                });
            }
            if g.default_policy == ControlPolicy::Directed {
                diagnostics.push(ValidationDiagnostic {
                    definition_id: gid.clone(),
                    severity: "error".into(),
                    code: "UNSUPPORTED".into(),
                    message: format!("graph {gid}: control policy {:?} is not supported by this runtime (specified in section 13; not built)", g.default_policy),
                });
            }
            for (nid, node) in &g.nodes {
                // "main" is the implicit arc of a node that names none.
                if !g.arcs.is_empty() && node.arc_id != "main" && !g.arcs.contains(&node.arc_id) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: nid.clone(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("node {nid} declares arc_id {:?}, which is not in graph {gid}'s arcs", node.arc_id),
                    });
                }
                if node.policy == ControlPolicy::Directed {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: nid.clone(),
                        severity: "error".into(),
                        code: "UNSUPPORTED".into(),
                        message: format!("node {nid}: control policy {:?} is not supported by this runtime (specified in section 13; not built)", node.policy),
                    });
                }
                for r in &node.roles {
                    if !g.roles.contains_key(r) {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: nid.clone(),
                            severity: "error".into(),
                            code: "UNKNOWN_REFERENCE".into(),
                            message: format!("node {nid} references unknown role {r}"),
                        });
                    }
                }
                if let RepeatScope::Binding { roles } = &node.repeat.scope {
                    for key_role in roles {
                        if !node.roles.contains(key_role) {
                            diagnostics.push(ValidationDiagnostic {
                                definition_id: nid.clone(),
                                severity: "error".into(),
                                code: "UNKNOWN_REFERENCE".into(),
                                message: format!("node {nid} repeats per binding of role {key_role}, which the node does not have"),
                            });
                        }
                    }
                }
                // The timeout (spec 8, 12.2): a positive deadline, and a disposition that is an outcome of the node.
                if node.timeout_ticks.map_or(false, |t| t <= 0) || (node.timeout_ticks.is_none() && (node.timeout_outcome.is_some() || node.timeout_after_event.is_some())) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: nid.clone(),
                        severity: "error".into(),
                        code: "INVALID_SCHEMA".into(),
                        message: format!("node {nid}: a timeout needs a positive number of ticks"),
                    });
                }
                if let Some(out) = &node.timeout_outcome {
                    if !node.outcomes.iter().any(|o| o.id == *out) {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: nid.clone(),
                            severity: "error".into(),
                            code: "UNKNOWN_REFERENCE".into(),
                            message: format!("node {nid}: its timeout commits outcome {out}, which the node does not have"),
                        });
                    }
                }
                if let FailurePolicy::Resolve { outcome } = &node.failure_policy {
                    if !node.outcomes.iter().any(|o| o.id == *outcome) {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: nid.clone(),
                            severity: "error".into(),
                            code: "UNKNOWN_REFERENCE".into(),
                            message: format!("node {nid}: its failure policy commits outcome {outcome}, which the node does not have"),
                        });
                    }
                }
                if let FailurePolicy::Substitute { role, max_substitutions } = &node.failure_policy {
                    if *max_substitutions == 0 {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: nid.clone(),
                            severity: "error".into(),
                            code: "INVALID_SCHEMA".into(),
                            message: format!("node {nid}: substitute failure policy needs max_substitutions >= 1"),
                        });
                    }
                    if !role.is_empty() {
                        match g.roles.get(role) {
                            None => diagnostics.push(ValidationDiagnostic {
                                definition_id: nid.clone(),
                                severity: "error".into(),
                                code: "UNKNOWN_REFERENCE".into(),
                                message: format!("node {nid}: substitute failure policy names unknown role {role}"),
                            }),
                            Some(_) if !node.roles.contains(role) => diagnostics.push(ValidationDiagnostic {
                                definition_id: nid.clone(),
                                severity: "error".into(),
                                code: "UNKNOWN_REFERENCE".into(),
                                message: format!("node {nid}: substitute failure policy names role {role}, which the node does not bind"),
                            }),
                            Some(rd) if !rd.replacement_allowed => diagnostics.push(ValidationDiagnostic {
                                definition_id: nid.clone(),
                                severity: "error".into(),
                                code: "INVALID_SCHEMA".into(),
                                message: format!("node {nid}: substitute failure policy targets role {role}, which forbids replacement"),
                            }),
                            Some(_) => {}
                        }
                    }
                }
                if is_statically_contradictory(&node.eligibility) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: nid.clone(),
                        severity: "error".into(),
                        code: "STATIC_CONTRADICTION".into(),
                        message: format!("node {nid} has statically contradictory eligibility condition"),
                    });
                }
                // Spec 8.1: what a node asks for when it starts is what its kind says it asks for, and an observe or a
                // narrative node asks for nothing. An outcome's effects are committed with it and may create an external
                // request (spec 16), so the outcome of a node that asks for something may ask for what follows from it,
                // of any kind.
                let asks = |e: &NarrativeEffect| match e {
                    NarrativeEffect::RequestWorldAction { .. } => Some(crate::schema::NodeKind::WorldAction),
                    NarrativeEffect::RequestHostTask { .. } => Some(crate::schema::NodeKind::HostTask),
                    NarrativeEffect::RequestDisclosure { .. } | NarrativeEffect::RequestDisclosureDetailed { .. } => Some(crate::schema::NodeKind::Disclose),
                    _ => None,
                };
                let asks_nothing = matches!(node.kind, crate::schema::NodeKind::Observe | crate::schema::NodeKind::Narrative);
                let at_start = node.start_effects.iter().filter_map(asks).filter(|k| *k != node.kind);
                let at_outcome = node.outcomes.iter().flat_map(|o| o.effects.iter()).filter_map(asks).filter(|_| asks_nothing);
                for _ in at_start.chain(at_outcome) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: nid.clone(),
                        severity: "error".into(),
                        code: "POLICY_VIOLATION".into(),
                        message: format!("node {nid} of kind {} cannot carry this external effect", node.kind.as_str()),
                    });
                }
                if let Some(policy) = node.late_result_policy.as_ref().or(g.late_result_policy.as_ref()) {
                    if matches!(policy, LateResultPolicy::Compensate { .. }) &&
                        matches!(node.kind, crate::schema::NodeKind::Observe | crate::schema::NodeKind::Narrative)
                    {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: nid.clone(),
                            severity: "error".into(),
                            code: "POLICY_VIOLATION".into(),
                            message: format!("node {nid} of kind {} cannot compensate a late result", node.kind.as_str()),
                        });
                    }
                }
                if node.policy == ControlPolicy::Scripted && node.alternate_disposition.is_none() {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: nid.clone(),
                        severity: "error".into(),
                        code: "INVALID_SCHEMA".into(),
                        message: format!("scripted node {nid} requires alternate_disposition"),
                    });
                }
                // Check observational policy isolation (spec 13, AT-48): neither start_effects, outcome.effects, nor
                // late_result_policy may issue world-changing requests under Observational policy.
                let is_world_req = |e: &NarrativeEffect| matches!(e, NarrativeEffect::RequestWorldAction { .. });
                let is_ext_req = |e: &NarrativeEffect| {
                    matches!(
                        e,
                        NarrativeEffect::RequestWorldAction { .. }
                            | NarrativeEffect::RequestHostTask { .. }
                            | NarrativeEffect::RequestDisclosure { .. }
                            | NarrativeEffect::RequestDisclosureDetailed { .. }
                    )
                };
                if node.policy == ControlPolicy::Observational {
                    let has_world_req = node.start_effects.iter().any(is_world_req)
                        || node.outcomes.iter().any(|o| o.effects.iter().any(is_world_req))
                        || matches!(
                            node.late_result_policy.as_ref().or(g.late_result_policy.as_ref()),
                            Some(LateResultPolicy::Compensate { target_adapter, .. }) if target_adapter == "world"
                        );
                    if has_world_req {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: nid.clone(),
                            severity: "error".into(),
                            code: "POLICY_VIOLATION".into(),
                            message: format!("observational node {nid} cannot request world-changing actions"),
                        });
                    }
                }
                // Spec 8.1 NodeKind enforcement: Narrative nodes change only narrative state; Observe nodes recognize
                // committed occurrences and do not issue external start requests.
                if node.kind == crate::schema::NodeKind::Narrative
                    && (node.start_effects.iter().any(is_ext_req) || node.outcomes.iter().any(|o| o.effects.iter().any(is_ext_req)))
                {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: nid.clone(),
                        severity: "error".into(),
                        code: "POLICY_VIOLATION".into(),
                        message: format!("narrative node {nid} changes only narrative state and cannot issue external requests"),
                    });
                }
                if node.kind == crate::schema::NodeKind::Observe && node.start_effects.iter().any(is_ext_req) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: nid.clone(),
                        severity: "error".into(),
                        code: "POLICY_VIOLATION".into(),
                        message: format!("observe node {nid} cannot issue external requests in start_effects"),
                    });
                }
                // Validate internal references inside conditions and effects (spec 25.1 step 2).
                Self::validate_cond_refs(g, nid, &node.eligibility, &mut diagnostics);
                if let Some(inv) = &node.invalidation {
                    Self::validate_cond_refs(g, nid, &inv.when, &mut diagnostics);
                }
                for eff in &node.start_effects {
                    Self::validate_effect_refs(g, nid, eff, &mut diagnostics);
                }
                for out in &node.outcomes {
                    Self::validate_cond_refs(g, nid, &out.when, &mut diagnostics);
                    for eff in &out.effects {
                        Self::validate_effect_refs(g, nid, eff, &mut diagnostics);
                    }
                }
            }
            // Roles (spec 25.1 steps 2 and 3): the roles a role must be distinct from and the node and role it
            // inherits from exist; its cardinality binds at least one entity and no fewer at most than at least.
            for (rid, role) in &g.roles {
                let mut unknown = |message: String| diagnostics.push(ValidationDiagnostic { definition_id: rid.clone(), severity: "error".into(), code: "UNKNOWN_REFERENCE".into(), message });
                for other in &role.distinct_from {
                    if !g.roles.contains_key(other) {
                        unknown(format!("role {rid} must be distinct from unknown role {other}"));
                    }
                }
                if let RoleMode::Inherited { from_node, role_id: from_role } = &role.mode {
                    if !g.nodes.contains_key(from_node) {
                        unknown(format!("role {rid} inherits from unknown node {from_node}"));
                    }
                    match g.roles.get(from_role) {
                        None => unknown(format!("role {rid} inherits unknown role {from_role}")),
                        // The inherited role takes every entity its source bound (spec 11; 25.1 step 3): a source that
                        // may bind more than it allows, or fewer than it needs, would break it at run time.
                        Some(src) if src.max_cardinality > role.max_cardinality || src.min_cardinality < role.min_cardinality => diagnostics.push(ValidationDiagnostic {
                            definition_id: rid.clone(),
                            severity: "error".into(),
                            code: "INVALID_SCHEMA".into(),
                            message: format!(
                                "role {rid} takes {}..{} entities and inherits role {from_role}, which binds {}..{}",
                                role.min_cardinality, role.max_cardinality, src.min_cardinality, src.max_cardinality
                            ),
                        }),
                        Some(_) => {}
                    }
                }
                if role.max_cardinality == 0 || role.min_cardinality > role.max_cardinality {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: rid.clone(),
                        severity: "error".into(),
                        code: "INVALID_SCHEMA".into(),
                        message: format!("role {rid} has cardinality {}..{}", role.min_cardinality, role.max_cardinality),
                    });
                }
            }
            for e in &g.edges {
                if !g.nodes.contains_key(&e.source_node) || !g.nodes.contains_key(&e.target_node) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: e.id.clone(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("edge {} references unknown node {} -> {}", e.id, e.source_node, e.target_node),
                    });
                }
                // Spec 10: the source outcome filter names an outcome of the source; a `resolves` edge names an
                // obligation of the graph and disposes of it with its source outcome, which the obligation permits
                // (spec 17: "Map each authored disposition to a terminal state").
                let mut problem = |code: &str, message: String| diagnostics.push(ValidationDiagnostic { definition_id: e.id.clone(), severity: "error".into(), code: code.into(), message });
                if let (Some(out), Some(src)) = (&e.source_outcome, g.nodes.get(&e.source_node)) {
                    if !src.outcomes.iter().any(|o| o.id == *out) {
                        problem("UNKNOWN_REFERENCE", format!("edge {} filters on outcome {out}, which node {} does not have", e.id, e.source_node));
                    }
                }
                if e.kind == EdgeKind::Resolves {
                    match (e.token.as_ref().map(|t| (t, g.obligations.get(t))), &e.source_outcome) {
                        (None, _) => problem("INVALID_SCHEMA", format!("resolves edge {} names no obligation in its token", e.id)),
                        (Some((t, None)), _) => problem("UNKNOWN_REFERENCE", format!("resolves edge {} names unknown obligation {t}", e.id)),
                        (Some(_), None) => problem("INVALID_SCHEMA", format!("resolves edge {} disposes with its source outcome and names none", e.id)),
                        (Some((t, Some(ob))), Some(out)) if !ob.permitted_dispositions.contains(out) => {
                            problem("UNKNOWN_REFERENCE", format!("resolves edge {}: obligation {t} does not permit the disposition {out}", e.id))
                        }
                        _ => {}
                    }
                    if e.obligation_status.map_or(false, |st| !st.is_terminal()) {
                        problem("INVALID_SCHEMA", format!("resolves edge {} maps its disposition to a state that does not end the obligation", e.id));
                    }
                    if let (Some(ob_id), Some(out)) = (&e.token, &e.source_outcome) {
                        let st = e.obligation_status.unwrap_or(ObligationStatus::Fulfilled);
                        if let Some(expected) = g.obligation_disposition_states.get(ob_id).and_then(|m| m.get(out)) {
                            if *expected != st {
                                problem(
                                    "INVALID_SCHEMA",
                                    format!("resolves edge {} disposes obligation {ob_id} with {out:?} as {}, but disposition_states maps it to {}", e.id, st.as_str(), expected.as_str()),
                                );
                            }
                        }
                    }
                }
                // Spec 10: "Use an explicit correlation rule for repeated nodes ... Reject ambiguous references."
                // A node can have several occurrences when it may repeat or counts its repeats per binding. An edge
                // between two such nodes that says no rule does not say which occurrence of one it means of the other.
                let repeats = |nid: &str| g.nodes.get(nid).map_or(false, |n| n.repeat.max_count > 1 || matches!(n.repeat.scope, RepeatScope::Binding { .. }));
                if e.correlation.is_none() && repeats(&e.source_node) && repeats(&e.target_node) {
                    problem(
                        "AMBIGUOUS_REFERENCE",
                        format!("edge {} joins node {}, which repeats, to node {}, which repeats, and declares no binding_correlation (any, latest, same_binding_key or an occurrence)", e.id, e.source_node, e.target_node),
                    );
                }
                if let (Some(src), Some(dst)) = (g.nodes.get(&e.source_node), g.nodes.get(&e.target_node)) {
                    match &e.correlation {
                        Some(BindingCorrelation::SameBindingKey { roles }) if roles.is_empty() => {
                            if e.key_roles(g).is_empty() {
                                problem("AMBIGUOUS_REFERENCE", format!("edge {} correlates by binding key and nodes {} and {} have no role in common to correlate by", e.id, e.source_node, e.target_node));
                            }
                        }
                        Some(BindingCorrelation::SameBindingKey { roles }) => {
                            for r in roles {
                                if !src.roles.contains(r) || !dst.roles.contains(r) {
                                    problem("UNKNOWN_REFERENCE", format!("edge {} correlates by role {r}, which nodes {} and {} do not both have", e.id, e.source_node, e.target_node));
                                }
                            }
                        }
                        // A dependency edge counts the occurrences of its source, an effect edge those of its target.
                        Some(BindingCorrelation::Occurrence { ordinal }) => {
                            let counted = if e.kind.is_effect() { dst } else { src };
                            if !matches!(counted.repeat.scope, RepeatScope::Binding { .. }) && *ordinal > counted.repeat.max_count {
                                problem(
                                    "UNKNOWN_REFERENCE",
                                    format!("edge {} means occurrence {ordinal} of node {}, which has at most {}", e.id, counted.id, counted.repeat.max_count),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                if matches!(e.kind, EdgeKind::Escalates | EdgeKind::Resolves) && e.correlation.as_ref().map_or(false, |c| *c != BindingCorrelation::Any) {
                    problem(
                        "INVALID_SCHEMA",
                        format!("{} edge {} declares a {} correlation, and a {} edge acts on a node's urgency or an obligation, not on occurrences", e.kind.as_str(), e.id, e.effective_correlation().as_str(), e.kind.as_str()),
                    );
                }
            }
            for (oid, ob) in &g.obligations {
                if !g.nodes.contains_key(&ob.open_on) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: oid.clone(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("obligation {oid} opens on unknown node {}", ob.open_on),
                    });
                }
                for step in &ob.escalation {
                    if let Some(target) = &step.target_node {
                        if !g.nodes.contains_key(target) {
                            diagnostics.push(ValidationDiagnostic {
                                definition_id: oid.clone(),
                                severity: "error".into(),
                                code: "UNKNOWN_REFERENCE".into(),
                                message: format!("obligation {oid} escalation step {} targets unknown node {target}", step.id),
                            });
                        }
                    }
                }
                // Spec 17: "An expired deadline shall trigger escalation or a declared disposition". A step is due by
                // the deadline when its threshold is at or before it (both count from the obligation's opening).
                if !g.deadline_dispositions.contains_key(oid) && !ob.escalation.iter().any(|step| step.after_ticks <= ob.deadline_ticks) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: oid.clone(),
                        severity: rules.severity("NOTHING_DECLARED", "warning"),
                        code: "NOTHING_DECLARED".into(),
                        message: format!(
                            "obligation {oid}: its deadline ({} ticks after it opens) triggers neither a declared deadline disposition nor an escalation step due by then",
                            ob.deadline_ticks
                        ),
                    });
                }
            }
            // What a deadline disposes of an obligation with: an obligation of the graph, a disposition it
            // permits, and a state that ends it (spec 17: "Map each authored disposition to a terminal state").
            for (oid, declared) in &g.deadline_dispositions {
                let problem = match g.obligations.get(oid) {
                    None => Some(("UNKNOWN_REFERENCE", format!("graph {gid} declares a deadline disposition for unknown obligation {oid}"))),
                    Some(ob) if !ob.permitted_dispositions.contains(&declared.disposition) => {
                        Some(("UNKNOWN_REFERENCE", format!("obligation {oid}: its deadline disposition {:?} is not one of its permitted dispositions", declared.disposition)))
                    }
                    Some(_) if !declared.status.is_terminal() => {
                        Some(("INVALID_SCHEMA", format!("obligation {oid}: its deadline disposition must end it, and {:?} is not a terminal status", declared.status.as_str())))
                    }
                    Some(_) if g.obligation_disposition_states.get(oid).and_then(|m| m.get(&declared.disposition)).map_or(false, |exp| *exp != declared.status) => {
                        Some(("INVALID_SCHEMA", format!("obligation {oid}: its deadline disposition {:?} has status {} which disagrees with disposition_states", declared.disposition, declared.status.as_str())))
                    }
                    Some(_) => None,
                };
                if let Some((code, message)) = problem {
                    diagnostics.push(ValidationDiagnostic { definition_id: oid.clone(), severity: "error".into(), code: code.into(), message });
                }
            }
            for (oid, state_map) in &g.obligation_disposition_states {
                match g.obligations.get(oid) {
                    None => diagnostics.push(ValidationDiagnostic {
                        definition_id: oid.clone(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("graph {gid} declares disposition_states for unknown obligation {oid}"),
                    }),
                    Some(ob) => {
                        for (disp, st) in state_map {
                            if !ob.permitted_dispositions.contains(disp) {
                                diagnostics.push(ValidationDiagnostic {
                                    definition_id: oid.clone(),
                                    severity: "error".into(),
                                    code: "UNKNOWN_REFERENCE".into(),
                                    message: format!("obligation {oid}: disposition_states names unpermitted disposition {disp:?}"),
                                });
                            }
                            if !st.is_terminal() {
                                diagnostics.push(ValidationDiagnostic {
                                    definition_id: oid.clone(),
                                    severity: "error".into(),
                                    code: "INVALID_SCHEMA".into(),
                                    message: format!("obligation {oid}: disposition_states[{disp:?}] must be a terminal status, not {}", st.as_str()),
                                });
                            }
                        }
                    }
                }
            }
            for (oid, rcs) in &g.obligation_resolution_conditions {
                match g.obligations.get(oid) {
                    None => diagnostics.push(ValidationDiagnostic {
                        definition_id: oid.clone(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("graph {gid} declares resolution_conditions for unknown obligation {oid}"),
                    }),
                    Some(ob) => {
                        for rc in rcs {
                            Self::validate_cond_refs(g, oid, &rc.when, &mut diagnostics);
                            if is_statically_contradictory(&rc.when) {
                                diagnostics.push(ValidationDiagnostic {
                                    definition_id: oid.clone(),
                                    severity: "error".into(),
                                    code: "STATIC_CONTRADICTION".into(),
                                    message: format!("obligation {oid}: resolution condition for {:?} is statically contradictory", rc.disposition),
                                });
                            }
                            if !ob.permitted_dispositions.contains(&rc.disposition) {
                                diagnostics.push(ValidationDiagnostic {
                                    definition_id: oid.clone(),
                                    severity: "error".into(),
                                    code: "UNKNOWN_REFERENCE".into(),
                                    message: format!("obligation {oid}: resolution condition uses unpermitted disposition {:?}", rc.disposition),
                                });
                            }
                            if !rc.status.is_terminal() {
                                diagnostics.push(ValidationDiagnostic {
                                    definition_id: oid.clone(),
                                    severity: "error".into(),
                                    code: "INVALID_SCHEMA".into(),
                                    message: format!("obligation {oid}: resolution condition status {} is not terminal", rc.status.as_str()),
                                });
                            }
                            if let Some(expected) = g.obligation_disposition_states.get(oid).and_then(|m| m.get(&rc.disposition)) {
                                if *expected != rc.status {
                                    diagnostics.push(ValidationDiagnostic {
                                        definition_id: oid.clone(),
                                        severity: "error".into(),
                                        code: "INVALID_SCHEMA".into(),
                                        message: format!("obligation {oid}: resolution condition for {:?} uses status {}, contradicting disposition_states ({})", rc.disposition, rc.status.as_str(), expected.as_str()),
                                    });
                                }
                            }
                        }
                    }
                }
            }
            for t in &g.activation_triggers {
                if t.event_type.is_none() && t.condition.is_none() {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: t.id.clone(),
                        severity: "error".into(),
                        code: "INVALID_SCHEMA".into(),
                        message: format!("trigger {} on graph {gid} must declare event_type or condition", t.id),
                    });
                }
                if let Some(cond) = &t.condition {
                    if is_statically_contradictory(cond) {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: t.id.clone(),
                            severity: "error".into(),
                            code: "STATIC_CONTRADICTION".into(),
                            message: format!("trigger {} on graph {gid} has statically contradictory condition", t.id),
                        });
                    }
                }
            }
            // Validate graph completion condition, constraints, outcome groups, and trigger conditions (spec 25.1 step 2).
            Self::validate_cond_refs(g, gid, &g.completion_condition, &mut diagnostics);
            for c in &g.constraints {
                if let Some(target) = &c.target_node {
                    if !g.nodes.contains_key(target) {
                        diagnostics.push(ValidationDiagnostic {
                            definition_id: c.id.clone(),
                            severity: "error".into(),
                            code: "UNKNOWN_REFERENCE".into(),
                            message: format!("constraint {} targets unknown node {target}", c.id),
                        });
                    }
                }
                Self::validate_cond_refs(g, &c.id, &c.condition, &mut diagnostics);
            }
            for (i, left) in g.constraints.iter().enumerate() {
                if !left.hard {
                    continue;
                }
                for right in g.constraints.iter().skip(i + 1) {
                    if !right.hard
                        || left.evaluation_phase != right.evaluation_phase
                        || !Self::constraint_pairs_conflict(&left.condition, &right.condition)
                    {
                        continue;
                    }
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: left.id.clone(),
                        severity: "error".into(),
                        code: "CONSTRAINT_CONFLICT".into(),
                        message: format!(
                            "constraints {} and {} are contradictory hard constraints",
                            left.id, right.id
                        ),
                    });
                }
            }
            for og in &g.outcome_groups {
                if og.min_count > og.max_count {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: og.id.clone(),
                        severity: "error".into(),
                        code: "INVALID_SCHEMA".into(),
                        message: format!("outcome group {} has min_count {} > max_count {}", og.id, og.min_count, og.max_count),
                    });
                }
                for (nid, oid) in &og.member_outcomes {
                    match g.nodes.get(nid) {
                        None => diagnostics.push(ValidationDiagnostic {
                            definition_id: og.id.clone(),
                            severity: "error".into(),
                            code: "UNKNOWN_REFERENCE".into(),
                            message: format!("outcome group {} references unknown node {nid}", og.id),
                        }),
                        Some(n) if !n.outcomes.iter().any(|o| o.id == *oid) => diagnostics.push(ValidationDiagnostic {
                            definition_id: og.id.clone(),
                            severity: "error".into(),
                            code: "UNKNOWN_REFERENCE".into(),
                            message: format!("outcome group {} references unknown outcome {oid} on node {nid}", og.id),
                        }),
                        Some(_) => {}
                    }
                }
            }
            for t in &g.activation_triggers {
                if let Some(cond) = &t.condition {
                    Self::validate_cond_refs(g, &t.id, cond, &mut diagnostics);
                }
            }
        }
        let valid = !diagnostics.iter().any(|d| d.severity == "error");
        ValidationReport { valid, manifest_hash: pack.manifest_hash(), diagnostics }
    }

    fn validate_cond_refs(g: &GraphDef, def_id: &str, cond: &crate::logic::CondExpr, diagnostics: &mut Vec<ValidationDiagnostic>) {
        use crate::logic::CondExpr;
        let mut unknown = |msg: String| {
            diagnostics.push(ValidationDiagnostic {
                definition_id: def_id.into(),
                severity: "error".into(),
                code: "UNKNOWN_REFERENCE".into(),
                message: msg,
            });
        };
        match cond {
            CondExpr::All(args) | CondExpr::Any(args) => {
                for a in args {
                    Self::validate_cond_refs(g, def_id, a, diagnostics);
                }
            }
            CondExpr::Not(inner) => Self::validate_cond_refs(g, def_id, inner, diagnostics),
            CondExpr::NodeOutcomeIs { node_id, outcome_id } => match g.nodes.get(node_id) {
                None => unknown(format!("condition in {def_id} references unknown node {node_id}")),
                Some(n) if !n.outcomes.iter().any(|o| o.id == *outcome_id) => {
                    unknown(format!("condition in {def_id} references unknown outcome {outcome_id} on node {node_id}"))
                }
                Some(_) => {}
            },
            CondExpr::ObligationIs { obligation_def_id, .. } | CondExpr::LatestObligationIs { obligation_def_id, .. } => {
                if !g.obligations.contains_key(obligation_def_id) {
                    unknown(format!("condition in {def_id} references unknown obligation {obligation_def_id}"));
                }
            }
            CondExpr::EventMatched { role_id: Some(r), .. } => {
                if !g.roles.contains_key(r) {
                    unknown(format!("condition in {def_id} references unknown role {r}"));
                }
            }
            CondExpr::EntityAvailable { role } | CondExpr::EntityAttrEquals { role, .. } => {
                if !g.roles.contains_key(role) {
                    unknown(format!("condition in {def_id} references unknown role {role}"));
                }
            }
            CondExpr::ObserverKnows { observer_role, .. } => {
                if !g.roles.contains_key(observer_role) {
                    unknown(format!("condition in {def_id} references unknown role {observer_role}"));
                }
            }
            CondExpr::RelationshipAtLeast { source_role, target_role, .. } => {
                if !g.roles.contains_key(source_role) {
                    unknown(format!("condition in {def_id} references unknown role {source_role}"));
                }
                if !g.roles.contains_key(target_role) {
                    unknown(format!("condition in {def_id} references unknown role {target_role}"));
                }
            }
            CondExpr::Lit(_)
            | CondExpr::WorldFactEquals { .. }
            | CondExpr::EventOccurred { .. }
            | CondExpr::EventMatched { role_id: None, .. }
            | CondExpr::EventWithin { .. }
            | CondExpr::GateActive { .. }
            | CondExpr::AllObligationsDisposed
            | CondExpr::HasAssertion { .. }
            | CondExpr::AudienceDisclosed { .. }
            | CondExpr::TickAtLeast(_)
            | CondExpr::RequestResultIs { .. } => {}
        }
    }

    fn validate_effect_refs(g: &GraphDef, def_id: &str, eff: &NarrativeEffect, diagnostics: &mut Vec<ValidationDiagnostic>) {
        match eff {
            NarrativeEffect::OpenObligation { obligation_def_id } => {
                if !g.obligations.contains_key(obligation_def_id) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: def_id.into(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("effect in {def_id} opens unknown obligation {obligation_def_id}"),
                    });
                }
            }
            NarrativeEffect::DisposeObligation { obligation_def_id, disposition, terminal_status } => {
                match g.obligations.get(obligation_def_id) {
                    None => diagnostics.push(ValidationDiagnostic {
                        definition_id: def_id.into(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("effect in {def_id} disposes unknown obligation {obligation_def_id}"),
                    }),
                    Some(ob) if !ob.permitted_dispositions.contains(disposition) => diagnostics.push(ValidationDiagnostic {
                        definition_id: def_id.into(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("effect in {def_id} uses unpermitted disposition {disposition:?} for obligation {obligation_def_id}"),
                    }),
                    Some(_) => {
                        if let Some(expected) = g.obligation_disposition_states.get(obligation_def_id).and_then(|m| m.get(disposition)) {
                            if expected != terminal_status {
                                diagnostics.push(ValidationDiagnostic {
                                    definition_id: def_id.into(),
                                    severity: "error".into(),
                                    code: "INVALID_SCHEMA".into(),
                                    message: format!("effect in {def_id} disposes obligation {obligation_def_id} with {disposition:?} as {}, contradicting disposition_states ({})", terminal_status.as_str(), expected.as_str()),
                                });
                            }
                        }
                    }
                }
                if !terminal_status.is_terminal() {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: def_id.into(),
                        severity: "error".into(),
                        code: "INVALID_SCHEMA".into(),
                        message: format!("effect in {def_id} disposes obligation {obligation_def_id} with non-terminal status {}", terminal_status.as_str()),
                    });
                }
            }
            NarrativeEffect::AdjustUrgency { node_id, .. } => {
                if !g.nodes.contains_key(node_id) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: def_id.into(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("effect in {def_id} adjusts urgency of unknown node {node_id}"),
                    });
                }
            }
            NarrativeEffect::RequestWorldAction { actor_role: Some(r), .. } => {
                if !g.roles.contains_key(r) {
                    diagnostics.push(ValidationDiagnostic {
                        definition_id: def_id.into(),
                        severity: "error".into(),
                        code: "UNKNOWN_REFERENCE".into(),
                        message: format!("effect in {def_id} names unknown actor role {r}"),
                    });
                }
            }
            NarrativeEffect::EstablishAssertion { .. }
            | NarrativeEffect::EstablishAssertionDetailed { .. }
            | NarrativeEffect::SupersedeAssertion { .. }
            | NarrativeEffect::SupersedeAssertionDetailed { .. }
            | NarrativeEffect::RequestWorldAction { actor_role: None, .. }
            | NarrativeEffect::RequestHostTask { .. }
            | NarrativeEffect::RequestDisclosure { .. }
            | NarrativeEffect::RequestDisclosureDetailed { .. }
            | NarrativeEffect::SetGate { .. }
            | NarrativeEffect::ClearGate { .. } => {}
        }
    }

    pub fn create_domain(cfg: DomainConfig, content: impl Into<Shared<ContentPack>>, world_caps: &BTreeSet<String>) -> Result<Self> {
        let content = content.into();
        cfg.score.check()?;
        let observational_profile = cfg.observational_profile;
        let mut budget_ids = BTreeSet::new();
        for b in &cfg.budgets {
            let unknown_graph = matches!(&b.scope, BudgetScope::Graph(g) if !content.graphs.contains_key(g));
            if b.capacity < 0 || b.replenish_ticks < 0 || unknown_graph || !budget_ids.insert(b.id.as_str()) {
                return Err(NexusError::new(
                    ErrorCode::InvalidSchema,
                    format!("narrative budget {}: its capacity and replenishment are not negative, its id is its own and its graph is in the content", b.id),
                ));
            }
        }
        let rep = Self::validate_content_with_limits(&content, &cfg.validation, &cfg.limits);
        if !rep.valid {
            let msg = rep.diagnostics.iter().filter(|d| d.severity == "error").map(|d| d.message.as_str()).collect::<Vec<_>>().join("; ");
            return Err(NexusError::new(ErrorCode::InvalidSchema, format!("invalid content pack: {msg}")));
        }
        // AT-46: Missing required provider capability prevents activation
        for cap in &content.required_capabilities {
            if !world_caps.contains(cap) {
                return Err(NexusError::new(
                    ErrorCode::MissingCapability,
                    format!("content pack requires unsupported provider capability {cap}"),
                ));
            }
        }
        let mut names = Names::new(nexus::Labels::new(nexus::LabelSpace::new()));
        let compiled = std::sync::Arc::new(Compiled::new(&content, &mut names));
        let event_index = EventIndex::default();
        let execution_epoch = cfg.execution_epoch;
        Ok(OmenDomain {
            cfg,
            content,
            tick: 0,
            revision: 0,
            world_cursor: 0,
            world_revision: None,
            world_provider_id: None,
            instances: InstanceTable::new(names.clone(), compiled),
            schemas: std::sync::Arc::new(nexus::Schemas::new()),
            outbox: Outbox::from_rows(names.labels().clone(), []),
            reservations: Reservations::load(names.labels().clone(), []),
            holds: BTreeMap::new(),
            journal: Vec::new(),
            input_receipts: InputReceipts::load(names.labels().clone(), []),
            gateway_input_seq: 0,
            pending_gateway_inputs: Vec::new(),
            selection_traces: SelectionTraces::default(),
            activation_trace: Vec::new(),
            trigger_dedup_events: TriggerDedup::default(),
            trigger_counts: BTreeMap::new(),
            trigger_last_tick: BTreeMap::new(),
            trigger_condition_last: BTreeMap::new(),
            trigger_backlog: Vec::new(),
            event_index,
            attention: Attention::default(),
            last_epoch_work: EpochWork::default(),
            report_deferred: true,
            budget_use: BTreeMap::new(),
            continuation: None,
            next_id: 1,
            next_event_seq: 1,
            analysis_mode: observational_profile,
            execution_epoch,
            expired: ExpiredDetail::default(),
            unshortened: None,
            decision_point: None,
        })
    }

    /// Include the observer-filtered `deferred` list in NEXUS narrative epoch reports (default true).
    /// Disable it to skip projecting deferred nodes on every tick. The key is then absent.
    /// [Self::process_epoch] still records and returns all reasons. Restoring a checkpoint
    /// preserves the receiving domain's preference.
    pub fn set_report_deferred(&mut self, enabled: bool) {
        self.report_deferred = enabled;
    }

    /// Whether the NEXUS runner includes deferred diagnostics. Record this preference
    /// alongside inputs if replay compares complete epoch reports.
    pub fn reports_deferred(&self) -> bool {
        self.report_deferred
    }

    /// Updates the domain's execution epoch fence (persisted in checkpoints when set).
    pub fn set_execution_epoch(&mut self, epoch: Option<u64>) {
        self.execution_epoch = epoch;
    }

    /// Gives the domain a decision point: a host callback or any decision provider that answers who fills a role
    /// (spec 11; rule 3; D5). With none, the eligible candidates' stable id order stands.
    pub fn set_decision_point(&mut self, point: impl DecisionPoint + 'static) {
        self.decision_point = Some(Box::new(point));
    }

    /// Removes the decision point; the fixed-order default stands again.
    pub fn take_decision_point(&mut self) -> Option<Box<dyn DecisionPoint>> {
        self.decision_point.take()
    }

    pub fn has_decision_point(&self) -> bool {
        self.decision_point.is_some()
    }

    fn alloc_id(&mut self, prefix: &str) -> String {
        let id = format!("{prefix}:{}", self.next_id);
        self.next_id += 1;
        id
    }

    /// The label space the domain's names are numbered in: its own, or the one a composition shares between its
    /// engines ([`Self::share_labels`]).
    pub fn labels(&self) -> &nexus::Labels {
        self.instances.names.labels()
    }

    /// Names things in `labels` from here on: the space a composition shares between its engines, so a label is the
    /// same number in each. The content is compiled again in the new space and what the domain holds is read into
    /// it. Done at load, before play.
    pub fn share_labels(&mut self, labels: nexus::Labels) {
        let records: Vec<(String, GraphInstance)> = self.instances.iter().map(|(id, inst)| (id.clone(), inst.clone())).collect();
        self.reservations = Reservations::load(labels.clone(), self.reservations.iter().map(|(k,v)| (k.clone(),v.clone())));
        self.input_receipts = InputReceipts::load(labels.clone(), self.input_receipts.iter().map(|(k,r)| (k,r.clone())));
        self.outbox = Outbox::from_rows(labels.clone(), self.outbox.iter().map(|(id,r)| (id.clone(),r.clone())));
        let mut names = Names::new(labels);
        let compiled = std::sync::Arc::new(Compiled::new(&self.content, &mut names));
        self.instances = InstanceTable::new(names, compiled);
        self.schemas = std::sync::Arc::new(nexus::Schemas::new());
        for (id, inst) in records {
            self.instances.insert(id, inst);
        }
        self.rebuild_index();
    }

    /// The schemas NEXUS's typed form reads world events by, from a composition's vocabulary: a declared field of
    /// an event is read into the slot its schema gives it. With none, every event type is read as it is met.
    pub fn set_schemas(&mut self, schemas: nexus::Schemas) {
        self.schemas = std::sync::Arc::new(schemas);
    }

    /// Builds the index again from the rows: every candidate is stale (spec 27.3 step 4: "Rebuild derived indexes").
    fn rebuild_index(&mut self) {
        self.instances.sync();
        self.event_index = EventIndex::default();
        self.attention = Attention::default();
        self.instances.wake_all();
        let compiled = self.instances.compiled.clone();
        for at in 0..self.instances.row_count() {
            self.event_index.add_instance(&compiled, at, self.instances.row(at));
        }
    }

    /// Takes a new instance into the index.
    fn index_instance(&mut self, iid: &str) {
        self.instances.sync();
        if let Some(at) = self.instances.row_of_text(iid) {
            let compiled = self.instances.compiled.clone();
            self.event_index.add_instance(&compiled, at, self.instances.row(at));
        }
    }

    /// Takes an instance that has ended out of the index.
    fn drop_from_index(&mut self, iid: &str) {
        self.instances.sync();
        if let Some(at) = self.instances.row_of_text(iid) {
            let compiled = self.instances.compiled.clone();
            self.event_index.drop_instance(&compiled, at, self.instances.row(at));
        }
    }

    /// The instance's own state changed: every candidate of it and its completion are stale.
    fn touch_instance(&mut self, iid: &str) {
        if let Some(at) = self.instances.row_of_text(iid) {
            self.event_index.touch(at);
        }
    }

    /// Reads committed world events at the domain's edge and puts them to the instances (spec 9.3, 19.2). Returns
    /// how many times an event was put to an instance.
    fn route_events(&mut self, events: &[nexus::Event], indexed: bool) -> usize {
        let compiled = self.instances.compiled.clone();
        let arrived = crate::routing::arrive(events, &compiled, &mut self.schemas, &mut self.instances.names);
        self.event_index.route(&mut self.instances, &arrived, indexed)
    }

    /// Why each node of each running instance was left unselected when the scheduler last evaluated it, in instance
    /// and node order.
    fn unselected(&mut self) -> Deferred {
        self.instances.sync();
        let (parts, len) = self.event_index.unselected(&mut self.instances);
        Deferred { parts, len }
    }

    fn emit_event(
        &mut self,
        event_type: JournalEventType,
        instance_id: &str,
        node_id: Option<&str>,
        occurrence_id: Option<&str>,
        payload: Value,
        causes: Vec<String>,
        visibility: &str,
    ) -> String {
        // A record about a node's work is as visible as the node (spec 8 "visibility_policy"; AT-31): one written as
        // public takes the policy of the occurrence it names, of the source occurrence or the obligation its payload
        // names, or of its node.
        let visibility = if visibility == PUBLIC_POLICY { self.visibility_of(instance_id, node_id, occurrence_id, &payload) } else { visibility.to_string() };
        let visibility = visibility.as_str();
        let seq = self.next_event_seq;
        self.next_event_seq += 1;
        let eid = format!("cng:event:{seq}");
        self.journal.push(NarrativeEvent {
            event_id: eid.clone(),
            sequence: seq,
            tick: self.tick,
            event_type: event_type.as_str().into(),
            instance_id: instance_id.into(),
            node_id: node_id.map(str::to_string),
            occurrence_id: occurrence_id.map(str::to_string),
            payload,
            cause_event_refs: causes,
            visibility: visibility.into(),
        });
        eid
    }

    /// Starts a graph instance from the loaded content pack (spec 7.2, 22). The same thing as the input
    /// [`crate::vocabulary::InputType::InstantiateGraph`] through [`Self::submit_input`], under the same command id
    /// and payload: one door for a host, an intent or the narrative runner, and one receipt either way. The result
    /// is the instance id, which is also the receipt's message.
    pub fn instantiate_graph(
        &mut self,
        graph_id: &str,
        context: BTreeMap<nexus::Text, Value>,
        command_id: &str,
    ) -> Result<String> {
        let payload = Value::map([("graph_id", graph_id.into()), ("context", Value::Map(context.into()))]);
        Ok(self.submit_input(command_id, crate::vocabulary::InputType::InstantiateGraph.as_str(), None, payload)?.message)
    }

    /// Creates the instance; the caller holds the command's receipt. The context is the instance's (spec 7.2:
    /// "context parameters"), where a context role reads it.
    fn start_instance(&mut self, graph_id: &str, context: BTreeMap<nexus::Text, Value>) -> Result<String> {
        if !self.content.graphs.contains_key(graph_id) {
            return Err(NexusError::new(ErrorCode::UnknownReference, format!("unknown graph {graph_id}")));
        }
        // Spec 28: "Define configurable limits for ... concurrent instances ... Return a diagnostic and a continuation
        // token when a runtime limit is reached."
        if self.cfg.limits.max_concurrent_instances > 0 {
            let live = self.instances.counts().0;
            if live >= self.cfg.limits.max_concurrent_instances {
                return Err(NexusError::new(
                    ErrorCode::WorkLimitReached,
                    format!("{} concurrent instances are running, the limit of max_concurrent_instances; the start is refused until one ends", live),
                ));
            }
        }
        let inst_id = self.alloc_id("instance");
        let table = &mut self.instances;
        let inst = crate::table::InstanceRow::new(table.names.intern(&inst_id), table.names.intern(graph_id), &context, &mut table.names, &table.compiled);
        let vis = self.content.graphs.get(graph_id).map(Self::graph_event_visibility).unwrap_or_else(|| PUBLIC_POLICY.into());
        self.instances.put(inst_id.clone(), inst);
        self.index_instance(&inst_id);
        self.revision += 1;
        self.emit_event(JournalEventType::GraphInstantiated, &inst_id, None, None, Value::map([("graph_id", graph_id.into())]), vec![], &vis);
        Ok(inst_id)
    }

    /// What the most recent `process_epoch` examined (spec 28).
    pub fn last_epoch_work(&self) -> EpochWork {
        self.last_epoch_work
    }

    /// Validates issuer authority against domain-wide and adapter-specific allowlists (spec 22.1).
    fn authorize_issuer(&self, issuer_id: Option<&str>, adapter: Option<&str>) -> Result<()> {
        if let Some("") = issuer_id {
            return Err(NexusError::new(ErrorCode::NotAuthorised, "issuer_id must not be empty"));
        }
        if !self.cfg.authorized_issuers.is_empty() {
            match issuer_id {
                Some(id) if self.cfg.authorized_issuers.contains(id) => {}
                other => {
                    return Err(NexusError::new(
                        ErrorCode::NotAuthorised,
                        format!("issuer {other:?} is not authorised for domain {}", self.cfg.domain_id),
                    ));
                }
            }
        }
        if let Some(ad) = adapter {
            if let Some(allowed) = self.cfg.adapter_issuers.get(ad).filter(|s| !s.is_empty()) {
                match issuer_id {
                    Some(id) if allowed.contains(id) => {}
                    other => {
                        return Err(NexusError::new(
                            ErrorCode::NotAuthorised,
                            format!("issuer {other:?} is not authorised for target adapter {ad:?}"),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Submits an authorized host input with idempotency, conflict detection, and expected revision check (spec 22.1, AT-20..25, AT-29, AT-30).
    pub fn submit_input(
        &mut self,
        command_id: &str,
        input_type: &str,
        expected_revision: Option<u64>,
        payload: Value,
    ) -> Result<Receipt> {
        let rev = expected_revision.map(|r| format!("r{r}"));
        self.submit_input_internal(command_id, input_type, None, rev.as_deref(), None, payload)
    }

    /// Submits a host or adapter input carrying an explicit `issuer_id` validated against the domain's
    /// authority configuration (spec 22.1: "Validate issuer authority, command schema, target identity,
    /// and expected revision").
    pub fn submit_input_as(
        &mut self,
        command_id: &str,
        input_type: &str,
        issuer_id: &str,
        expected_revision: Option<u64>,
        payload: Value,
    ) -> Result<Receipt> {
        let rev = expected_revision.map(|r| format!("r{r}"));
        self.submit_input_internal(command_id, input_type, Some(issuer_id), rev.as_deref(), None, payload)
    }

    /// Submits an input evaluated immediately against the supplied live world frontier `world` (spec 16.1 step 7),
    /// so request outcomes referencing world predicates evaluate against `world` without waiting for the next epoch.
    pub fn submit_input_at_frontier(
        &mut self,
        command_id: &str,
        input_type: &str,
        issuer_id: Option<&str>,
        expected_revision: Option<u64>,
        payload: Value,
        world: &dyn WorldView,
    ) -> Result<Receipt> {
        let rev = expected_revision.map(|r| format!("r{r}"));
        let receipt = self.apply_input(command_id, input_type, issuer_id, rev.as_deref(), None, payload, Some(world))?;
        if cfg!(debug_assertions) {
            self.check_invariants()?;
        }
        Ok(receipt)
    }

    /// Queues an authorized host input into the durable gateway input sequence for merging at the next
    /// `process_epoch` frontier in strict §19.2 order (world events -> host inputs -> deadlines). Returns a
    /// `Status::Queued` receipt naming `gateway_sequence` in `details` (spec 19.2, 22.1, 22.2).
    pub fn enqueue_input(
        &mut self,
        command_id: &str,
        input_type: &str,
        expected_revision: Option<u64>,
        payload: Value,
    ) -> Result<Receipt> {
        let rev = expected_revision.map(|r| format!("r{r}"));
        self.enqueue_input_internal(command_id, input_type, None, rev.as_deref(), None, payload)
    }

    /// Queues an authorized host input carrying an explicit `issuer_id` into the durable gateway input sequence
    /// (spec 19.2, 22.1).
    pub fn enqueue_input_as(
        &mut self,
        command_id: &str,
        input_type: &str,
        issuer_id: &str,
        expected_revision: Option<u64>,
        payload: Value,
    ) -> Result<Receipt> {
        let rev = expected_revision.map(|r| format!("r{r}"));
        self.enqueue_input_internal(command_id, input_type, Some(issuer_id), rev.as_deref(), None, payload)
    }

    /// Current durable gateway input sequence counter (spec 19.2).
    pub fn gateway_input_sequence(&self) -> u64 {
        self.gateway_input_seq
    }

    /// Number of host inputs and ingested external events queued for the next epoch frontier merge.
    pub fn pending_gateway_input_count(&self) -> usize {
        self.pending_gateway_inputs.len()
    }

    pub(crate) fn submit_input_internal(
        &mut self,
        command_id: &str,
        input_type: &str,
        issuer_id: Option<&str>,
        expected_revision: Option<&str>,
        execution_epoch_check: Option<Option<u64>>,
        payload: Value,
    ) -> Result<Receipt> {
        if input_type == InputType::IngestExternalEvent.as_str() || self.cfg.defer_host_inputs_to_epoch {
            return self.enqueue_input_internal(command_id, input_type, issuer_id, expected_revision, execution_epoch_check, payload);
        }
        let receipt = self.apply_input(command_id, input_type, issuer_id, expected_revision, execution_epoch_check, payload, None)?;
        if cfg!(debug_assertions) {
            self.check_invariants()?;
        }
        Ok(receipt)
    }

    fn validate_external_event_payload(&self, payload: &Value) -> Result<()> {
        let _ = payload
            .get("event_type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "event_type must be a non-empty string"))?;
        if let Some(wid) = payload.get("world_id").filter(|v| **v != Value::Null) {
            let wid_s = wid
                .as_str()
                .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "world_id must be a string"))?;
            if wid_s != self.cfg.world_id {
                return Err(NexusError::new(
                    ErrorCode::IncompatibleVersion,
                    format!("external event world_id {wid_s:?} does not match domain world {}", self.cfg.world_id),
                ));
            }
        }
        if let Some(subs) = payload.get("subject_ids").filter(|v| **v != Value::Null) {
            let list = subs
                .as_list()
                .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "subject_ids must be a list of strings"))?;
            if list.iter().any(|x| x.as_str().is_none()) {
                return Err(NexusError::new(ErrorCode::InvalidSchema, "subject_ids must contain only strings"));
            }
        }
        if let Some(t) = payload.get("tick").filter(|v| **v != Value::Null) {
            if t.as_int().is_none() {
                return Err(NexusError::new(ErrorCode::InvalidSchema, "tick must be an integer"));
            }
        }
        Ok(())
    }

    fn build_ingested_event(&self, q: &QueuedGatewayInput) -> Result<nexus::Event> {
        let event_type = q
            .payload
            .get("event_type")
            .and_then(Value::as_str)
            .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "event_type must be a string"))?
            .to_string();
        let event_id = q
            .payload
            .get("event_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("ext:{}", q.command_id));
        let source = q
            .payload
            .get("source")
            .and_then(Value::as_str)
            .or(q.issuer_id.as_deref())
            .unwrap_or("external")
            .to_string();
        let tick = q.payload.get("tick").and_then(Value::as_int).unwrap_or(self.tick);
        let actor_id = q.payload.get("actor_id").and_then(Value::as_str).map(str::to_string);
        let subject_ids = q
            .payload
            .get("subject_ids")
            .and_then(Value::as_list)
            .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let payload = q.payload.get("payload").cloned().unwrap_or_else(|| Value::map([]));
        let visibility = q
            .payload
            .get("visibility")
            .and_then(Value::as_str)
            .unwrap_or(PUBLIC_POLICY)
            .to_string();
        Ok(nexus::Event {
            event_id,
            source,
            sequence: q.gateway_sequence,
            tick,
            event_type,
            actor_id,
            subject_ids,
            payload,
            cause_event_ids: Vec::new(),
            correlation_id: Some(q.command_id.clone()),
            visibility,
            schema_version: 1,
        })
    }

    fn enqueue_input_internal(
        &mut self,
        command_id: &str,
        input_type: &str,
        issuer_id: Option<&str>,
        expected_revision: Option<&str>,
        execution_epoch_check: Option<Option<u64>>,
        payload: Value,
    ) -> Result<Receipt> {
        self.authorize_issuer(issuer_id, None)?;
        if let Some(provided_epoch) = execution_epoch_check {
            if let Some(required_epoch) = self.execution_epoch {
                if provided_epoch != Some(required_epoch) {
                    return Err(NexusError::new(
                        ErrorCode::NotAuthorised,
                        format!("execution_epoch {provided_epoch:?} does not match domain epoch {required_epoch}"),
                    ));
                }
            }
        }
        let parsed_type = InputType::parse(input_type)
            .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("unknown input type {input_type:?}")))?;
        match parsed_type {
            InputType::AcknowledgeDisclosure => {
                self.authorize_issuer(issuer_id, Some("disclosure"))?;
            }
            InputType::RecordRequestDispatched | InputType::RecordRequestAck | InputType::RecordTaskResult => {
                if let Some(req_id) = payload.get("request_id").and_then(Value::as_str) {
                    if let Some(req) = self.outbox.get(req_id) {
                        let target_adapter = req.target_adapter.clone();
                        self.authorize_issuer(issuer_id, Some(&target_adapter))?;
                    }
                }
            }
            InputType::IngestExternalEvent => {
                self.validate_external_event_payload(&payload)?;
            }
            _ => {}
        }
        let canonical = Value::map([("type", input_type.into()), ("payload", payload.clone())]);
        let hash = json::hash(&canonical);
        if let Some(prev) = self.input_receipts.get(command_id) {
            if prev.payload_hash == hash {
                return Ok(prev.receipt.clone());
            }
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("command {command_id} reused with different payload")));
        }
        if let Some(exp) = expected_revision {
            let current = format!("r{}", self.revision);
            if exp != current {
                return Err(NexusError::new(ErrorCode::RevisionConflict, format!("expected revision {exp}, domain at {current}")));
            }
        }
        self.gateway_input_seq += 1;
        let seq = self.gateway_input_seq;
        self.pending_gateway_inputs.push(QueuedGatewayInput {
            gateway_sequence: seq,
            command_id: command_id.into(),
            input_type: input_type.into(),
            issuer_id: issuer_id.map(str::to_string),
            payload,
            payload_hash: hash.clone(),
        });
        let mut receipt = Receipt::new(command_id, Status::Queued);
        receipt.authority_revision = Some(format!("r{}", self.revision));
        receipt.details = Value::map([
            ("gateway_sequence", (seq as i64).into()),
            ("merge_rule", INPUT_MERGE_RULE.into()),
        ]);
        self.input_receipts.insert(command_id, StoredInputReceipt { payload_hash: hash, receipt: receipt.clone() });
        if cfg!(debug_assertions) {
            self.check_invariants()?;
        }
        Ok(receipt)
    }

    fn apply_input(
        &mut self,
        command_id: &str,
        input_type: &str,
        issuer_id: Option<&str>,
        expected_revision: Option<&str>,
        execution_epoch_check: Option<Option<u64>>,
        payload: Value,
        world: Option<&dyn WorldView>,
    ) -> Result<Receipt> {
        // Spec 22.1: Validate issuer authority and execution epoch before idempotency replay or mutation.
        self.authorize_issuer(issuer_id, None)?;
        if let Some(provided_epoch) = execution_epoch_check {
            if let Some(required_epoch) = self.execution_epoch {
                if provided_epoch != Some(required_epoch) {
                    return Err(NexusError::new(
                        ErrorCode::NotAuthorised,
                        format!("execution_epoch {provided_epoch:?} does not match domain epoch {required_epoch}"),
                    ));
                }
            }
        }
        // Check target-adapter issuer authority upfront when targeting an outbox request so an unauthorized
        // adapter cannot even replay a cached receipt.
        let parsed_type = InputType::parse(input_type);
        match parsed_type {
            Some(InputType::AcknowledgeDisclosure) => {
                self.authorize_issuer(issuer_id, Some("disclosure"))?;
            }
            Some(InputType::RecordRequestDispatched | InputType::RecordRequestAck | InputType::RecordTaskResult) => {
                if let Some(req_id) = payload.get("request_id").and_then(Value::as_str) {
                    if let Some(req) = self.outbox.get(req_id) {
                        let target_adapter = req.target_adapter.clone();
                        self.authorize_issuer(issuer_id, Some(&target_adapter))?;
                    }
                }
            }
            _ => {}
        }
        let canonical = Value::map([("type", input_type.into()), ("payload", payload.clone())]);
        let hash = json::hash(&canonical);
        if let Some(prev) = self.input_receipts.get(command_id) {
            if prev.payload_hash == hash {
                return Ok(prev.receipt.clone());
            }
            return Err(NexusError::new(ErrorCode::DuplicateConflict, format!("command {command_id} reused with different payload")));
        }
        if let Some(exp) = expected_revision {
            let current = format!("r{}", self.revision);
            if exp != current {
                return Err(NexusError::new(ErrorCode::RevisionConflict, format!("expected revision {exp}, domain at {current}")));
            }
        }
        let made = self.execute_input_body(input_type, issuer_id, &payload, world)?;
        self.revision += 1;
        let mut receipt = Receipt::new(command_id, Status::Completed);
        receipt.message = made;
        receipt.authority_revision = Some(format!("r{}", self.revision));
        self.input_receipts.insert(command_id, StoredInputReceipt { payload_hash: hash, receipt: receipt.clone() });
        Ok(receipt)
    }

    fn validate_disclosure_ack(schema: &Value, ack: &Value) -> Result<()> {
        let bad = |msg: String| NexusError::new(ErrorCode::InvalidSchema, format!("disclosure acknowledgment does not match ack_schema: {msg}"));
        let Some(smap) = schema.as_map() else {
            return Ok(());
        };
        let Some(amap) = ack.as_map() else {
            return Err(bad("acknowledgment payload must be an object".into()));
        };
        if let Some(req_list) = smap.get("required").and_then(Value::as_list) {
            for item in req_list {
                if let Some(field) = item.as_str() {
                    if matches!(amap.get(field), None | Some(Value::Null)) {
                        return Err(bad(format!("missing required field {field:?}")));
                    }
                }
            }
        }
        if let Some(fields) = smap.get("fields").and_then(Value::as_map) {
            for (k, v) in amap {
                if let Some(expected_ty) = fields.get(k).and_then(Value::as_str) {
                    let ok = match expected_ty {
                        "string" => matches!(v, Value::Str(_)),
                        "int" => matches!(v, Value::Int(_)),
                        "bool" => matches!(v, Value::Bool(_)),
                        "list" => matches!(v, Value::List(_)),
                        "map" => matches!(v, Value::Map(_)),
                        "any" => true,
                        _ => false,
                    };
                    if !ok {
                        return Err(bad(format!("field {k:?} must be of type {expected_ty:?}")));
                    }
                } else if smap.get("additional_fields").and_then(Value::as_bool) == Some(false) {
                    return Err(bad(format!("unexpected field {k:?} (additional_fields is false)")));
                }
            }
        } else if smap.get("additional_fields").and_then(Value::as_bool) == Some(false) && !amap.is_empty() {
            return Err(bad("unexpected extra fields (additional_fields is false)".into()));
        }
        Ok(())
    }

    fn execute_input_body(
        &mut self,
        input_type: &str,
        issuer_id: Option<&str>,
        payload: &Value,
        world: Option<&dyn WorldView>,
    ) -> Result<String> {
        let parsed_type = InputType::parse(input_type);
        let s = |k: &str| payload.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        // What the input made, for the receipt's message: the instance an instantiation started.
        let mut made = String::new();
        match parsed_type {
            Some(InputType::InstantiateGraph) => {
                // Spec 7.2, 22.1: graph instantiation is an input, with the context its context roles read.
                let graph_id = match payload.get("graph_id").and_then(Value::as_str) {
                    Some(g) => g,
                    None => return Err(NexusError::new(ErrorCode::InvalidSchema, "graph_id must be a string naming the graph to start")),
                };
                let context = match payload.get("context") {
                    None | Some(Value::Null) => BTreeMap::new(),
                    Some(Value::Map(m)) => m.clone().into_inner(),
                    Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "context must be a map of context values")),
                };
                made = self.start_instance(graph_id, context)?;
            }
            Some(InputType::RecordRequestDispatched) => {
                // Spec 16.2: track dispatch transition pending -> dispatched without resolving the occurrence.
                let req_id = payload
                    .get("request_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "request_id must be a string"))?
                    .to_string();
                let target_adapter = self
                    .outbox
                    .get(&req_id)
                    .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown request {req_id}")))?
                    .target_adapter
                    .clone();
                self.authorize_issuer(issuer_id, Some(&target_adapter))?;
                let req = self.outbox.get_mut(&req_id).unwrap();
                if req.status == RequestStatus::Pending {
                    req.status = RequestStatus::Dispatched;
                }
            }
            Some(InputType::RecordRequestAck) => {
                // AT-20: Queued/acknowledged receipt does NOT resolve the occurrence.
                let req_id = payload
                    .get("request_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "request_id must be a string"))?
                    .to_string();
                let target_adapter = self
                    .outbox
                    .get(&req_id)
                    .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown request {req_id}")))?
                    .target_adapter
                    .clone();
                self.authorize_issuer(issuer_id, Some(&target_adapter))?;
                let req = self.outbox.get_mut(&req_id).unwrap();
                if !req.status.is_terminal() && req.status != RequestStatus::CancelRequested {
                    req.status = RequestStatus::Acknowledged;
                }
            }
            Some(InputType::RecordTaskResult) => {
                let req_id = payload
                    .get("request_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "request_id must be a string"))?
                    .to_string();
                let st_str = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "status must be a string"))?
                    .to_string();
                let next_status = match st_str.as_str() {
                    "completed" => RequestStatus::Completed,
                    "failed" => RequestStatus::Failed,
                    "cancelled" => RequestStatus::Cancelled,
                    "expired" => RequestStatus::Expired,
                    "queued" | "acknowledged" => RequestStatus::Acknowledged,
                    other => {
                        return Err(NexusError::new(
                            ErrorCode::InvalidSchema,
                            format!("invalid task result status {other:?}; expected completed, failed, cancelled, expired, queued, or acknowledged"),
                        ));
                    }
                };
                let target_adapter = self
                    .outbox
                    .get(&req_id)
                    .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown request {req_id}")))?
                    .target_adapter
                    .clone();
                self.authorize_issuer(issuer_id, Some(&target_adapter))?;
                let result_val = payload.get("result").cloned().unwrap_or(Value::Null);
                let (inst_id, occ_id, already_terminal, was_cancel_requested) = {
                    let req = self.outbox.get_mut(&req_id).unwrap();
                    let was_term = req.status.is_terminal();
                    let was_cancel_req = req.status == RequestStatus::CancelRequested;
                    if !was_term {
                        if !(was_cancel_req && next_status == RequestStatus::Acknowledged) {
                            req.status = next_status;
                        }
                        if next_status != RequestStatus::Acknowledged {
                            req.result_payload = result_val.clone();
                        }
                    }
                    (req.instance_id.clone(), req.occurrence_id.clone(), was_term, was_cancel_req)
                };
                self.touch_instance(&inst_id);
                let occ_terminal = !occ_id.is_empty()
                    && self
                        .instances
                        .get(&inst_id)
                        .and_then(|i| i.occurrences.get(&occ_id))
                        .map_or(false, |o| o.status.is_terminal());
                if already_terminal || occ_terminal || was_cancel_requested {
                    let node_id = (!occ_id.is_empty())
                        .then(|| self.instances.get(&inst_id).and_then(|i| i.occurrences.get(&occ_id)).map(|o| o.node_id.clone()))
                        .flatten();
                    self.apply_late_result(
                        &inst_id,
                        node_id.as_deref(),
                        (!occ_id.is_empty()).then_some(occ_id.as_str()),
                        &req_id,
                        &st_str,
                    );
                } else if next_status == RequestStatus::Acknowledged {
                    // AT-20: Queued/acknowledged status does not resolve the occurrence.
                } else if occ_id.is_empty() {
                    // A request the domain made for itself (a role's world hold): nothing to resolve, but say how it went,
                    // under the held role's visibility policy so secret holds never leak to public observers (AT-31).
                    let vis = self
                        .outbox
                        .get(&req_id)
                        .and_then(|r| r.binding_references.first())
                        .map(|b| self.role_event_visibility(&inst_id, &b.role_id))
                        .unwrap_or_else(|| PUBLIC_POLICY.into());
                    self.emit_event(JournalEventType::HoldResult, &inst_id, None, None, Value::map([("request_id", req_id.as_str().into()), ("status", st_str.as_str().into())]), vec![], &vis);
                } else {
                    self.resolve_occurrence_from_request_at(&inst_id, &occ_id, &req_id, &st_str, world)?;
                }
            }
            Some(InputType::AcknowledgeDisclosure) => {
                // AT-30: Audience disclosure recorded ONLY upon host acknowledgment.
                let req_id = payload
                    .get("request_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "request_id must be a string"))?
                    .to_string();
                let (target_adapter, already_terminal, inst_id, occ_id) = {
                    let req = self
                        .outbox
                        .get(&req_id)
                        .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown request {req_id}")))?;
                    (req.target_adapter.clone(), req.status.is_terminal(), req.instance_id.clone(), req.occurrence_id.clone())
                };
                if target_adapter != "disclosure" {
                    return Err(NexusError::new(
                        ErrorCode::InvalidTransition,
                        format!("request {req_id} targets adapter {target_adapter:?}, not \"disclosure\""),
                    ));
                }
                self.authorize_issuer(issuer_id, Some("disclosure"))?;
                let occ_terminal = !occ_id.is_empty()
                    && self
                        .instances
                        .get(&inst_id)
                        .and_then(|i| i.occurrences.get(&occ_id))
                        .map_or(false, |o| o.status.is_terminal());
                // A request already finished is acknowledged once (spec 16.2; AT-21): a second acknowledgment is a
                // late result in the journal and records no second disclosure.
                if already_terminal || occ_terminal {
                    let node_id = (!occ_id.is_empty())
                        .then(|| self.instances.get(&inst_id).and_then(|i| i.occurrences.get(&occ_id)).map(|o| o.node_id.clone()))
                        .flatten();
                    self.apply_late_result(
                        &inst_id,
                        node_id.as_deref(),
                        (!occ_id.is_empty()).then_some(occ_id.as_str()),
                        &req_id,
                        "completed",
                    );
                    return Ok(String::new());
                }
                // Spec 18: validate host acknowledgment against the disclosure request's declared ack_schema.
                let ack_payload = payload.get("acknowledgment").cloned().unwrap_or(Value::Null);
                if let Some(schema) = self.outbox[&req_id].parameters.get("ack_schema").filter(|v| **v != Value::Null) {
                    Self::validate_disclosure_ack(schema, &ack_payload)?;
                }
                let (audience, content_ref, permitted_facts, perspective) = {
                    let req = self.outbox.get_mut(&req_id).unwrap();
                    req.status = RequestStatus::Completed;
                    let permitted_facts = req
                        .parameters
                        .get("permitted_facts")
                        .and_then(Value::as_list)
                        .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                    let perspective = req.parameters.get("perspective").and_then(Value::as_str).map(str::to_string);
                    (
                        req.parameters.get("audience_id").and_then(Value::as_str).unwrap_or("audience").to_string(),
                        req.parameters.get("content_ref").and_then(Value::as_str).unwrap_or("").to_string(),
                        permitted_facts,
                        perspective,
                    )
                };
                self.touch_instance(&inst_id);
                let did = self.alloc_id("disclosure");
                let tick = self.tick;
                if let Some(inst) = self.instances.get_mut(&inst_id) {
                    inst.disclosures.push(DisclosureRecord {
                        disclosure_id: did.clone(),
                        audience_id: audience.clone(),
                        content_ref: content_ref.clone(),
                        request_id: req_id.clone(),
                        acknowledged: true,
                        ack_tick: tick,
                        permitted_facts,
                        perspective,
                        ack_payload,
                    });
                }
                self.emit_event(JournalEventType::DisclosureAcknowledged, &inst_id, None, Some(&occ_id), Value::map([("disclosure_id", did.as_str().into()), ("audience_id", audience.as_str().into())]), vec![], PUBLIC_POLICY);
                self.resolve_occurrence_from_request_at(&inst_id, &occ_id, &req_id, "completed", world)?;
            }
            Some(InputType::DisposeObligation) => {
                // AT-29: Authorized non-fulfillment / administrative disposition permits graph completion.
                let inst_id = s("instance_id");
                let ob_def = s("obligation_def_id");
                let disp = s("disposition");
                let st = match s("status").as_str() {
                    "fulfilled" => ObligationStatus::Fulfilled,
                    "broken" => ObligationStatus::Broken,
                    "waived" => ObligationStatus::Waived,
                    "invalidated" => ObligationStatus::Invalidated,
                    other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("invalid terminal obligation status {other:?}"))),
                };
                let inst = self.instances.get_mut(&inst_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {inst_id}")))?;
                let ob = inst
                    .obligations
                    .values_mut()
                    .find(|o| o.definition_id == ob_def && !o.status.is_terminal())
                    .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("no open obligation {ob_def}")))?;
                // Spec 17: an obligation names its permitted dispositions, the acceptable resolutions it may be given
                // (7.1); authority disposes of it with one of them, as an effect or an edge must (25.1 step 3).
                if !self.content.graphs[&inst.graph_id].obligations.get(&ob_def).map_or(false, |def| def.permitted_dispositions.contains(&disp)) {
                    return Err(NexusError::new(
                        ErrorCode::PreconditionFailed,
                        format!("obligation {ob_def} of instance {inst_id} does not permit the disposition {disp:?}"),
                    ));
                }
                if let Some(expected) = self.content.graphs[&inst.graph_id].obligation_disposition_states.get(&ob_def).and_then(|m| m.get(&disp)) {
                    if *expected != st {
                        return Err(NexusError::new(
                            ErrorCode::PreconditionFailed,
                            format!("obligation {ob_def} maps disposition {disp:?} to status {}, not {}", expected.as_str(), st.as_str()),
                        ));
                    }
                }
                ob.status = st;
                ob.disposition = Some(disp.clone());
                let ob_id = ob.obligation_id.clone();
                self.touch_instance(&inst_id);
                self.emit_event(JournalEventType::ObligationDisposed, &inst_id, None, None, Value::map([("obligation_id", ob_id.as_str().into()), ("disposition", disp.as_str().into())]), vec![], PUBLIC_POLICY);
            }
            Some(t @ (InputType::SuspendObligation | InputType::ResumeObligation)) => {
                // Spec 17: obligation states `open` and `suspended`. A suspended obligation is still unresolved (a graph
                // does not complete while it is), and its deadline and escalations wait: they are read for open
                // obligations only, so a deadline that passed while it was suspended is read in the first epoch after it
                // is resumed.
                let suspending = t == InputType::SuspendObligation;
                let inst_id = s("instance_id");
                let ob_def = s("obligation_def_id");
                let (from, to, event) = if suspending {
                    (ObligationStatus::Open, ObligationStatus::Suspended, JournalEventType::ObligationSuspended)
                } else {
                    (ObligationStatus::Suspended, ObligationStatus::Open, JournalEventType::ObligationResumed)
                };
                let inst = self.instances.get_mut(&inst_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {inst_id}")))?;
                if inst.status.is_terminal() {
                    return Err(NexusError::new(ErrorCode::InvalidTransition, format!("instance {inst_id} has ended")));
                }
                let ob = inst
                    .obligations
                    .values_mut()
                    .filter(|o| o.definition_id == ob_def && o.status == from)
                    .min_by_key(|o| (o.created_tick, id_number(&o.obligation_id)))
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidTransition, format!("instance {inst_id} has no {} obligation {ob_def}", from.as_str())))?;
                ob.status = to;
                let ob_id = ob.obligation_id.clone();
                self.touch_instance(&inst_id);
                self.emit_event(event, &inst_id, None, None, Value::map([("obligation_id", ob_id.as_str().into())]), vec![], PUBLIC_POLICY);
            }
            Some(InputType::SuspendInstance) => {
                let inst_id = s("instance_id");
                let (graph_id, graph_policy, open_req_ids) = {
                    let inst = self.instances.get_mut(&inst_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {inst_id}")))?;
                    if inst.status.is_terminal() {
                        return Err(NexusError::new(ErrorCode::InvalidTransition, "cannot suspend terminal instance"));
                    }
                    inst.status = InstanceStatus::Suspended;
                    let graph = self.content.graphs.get(&inst.graph_id);
                    let gpol = graph.map(|g| g.suspension_policy).unwrap_or(SuspensionPolicy::Continue);
                    let reqs: Vec<(String, SuspensionPolicy)> = inst
                        .occurrences
                        .values()
                        .flat_map(|o| {
                            let pol = graph
                                .and_then(|g| g.nodes.get(&o.node_id))
                                .and_then(|n| n.suspension_policy)
                                .unwrap_or(gpol);
                            o.request_ids.iter().map(move |rid| (rid.clone(), pol))
                        })
                        .collect();
                    (inst.graph_id.clone(), gpol, reqs)
                };
                // Spec 7.2: "Active requests shall follow their configured suspension policy."
                for (req_id, pol) in open_req_ids {
                    if pol == SuspensionPolicy::Cancel {
                        if let Some(req) = self.outbox.get_mut(&req_id) {
                            if !req.status.is_terminal() {
                                req.status = RequestStatus::CancelRequested;
                            }
                        }
                    }
                }
                self.touch_instance(&inst_id);
                let vis = self.content.graphs.get(&graph_id).map(Self::graph_event_visibility).unwrap_or_else(|| PUBLIC_POLICY.into());
                self.emit_event(
                    JournalEventType::GraphSuspended,
                    &inst_id,
                    None,
                    None,
                    Value::map([
                        ("graph_id", graph_id.as_str().into()),
                        ("issuer_id", issuer_id.unwrap_or("").into()),
                        ("suspension_policy", graph_policy.as_str().into()),
                    ]),
                    vec![],
                    &vis,
                );
            }
            Some(InputType::ResumeInstance) => {
                let inst_id = s("instance_id");
                let graph_id = {
                    let inst = self.instances.get_mut(&inst_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {inst_id}")))?;
                    if inst.status != InstanceStatus::Suspended {
                        return Err(NexusError::new(ErrorCode::InvalidTransition, "instance is not suspended"));
                    }
                    inst.status = InstanceStatus::Running;
                    inst.graph_id.clone()
                };
                self.touch_instance(&inst_id);
                let vis = self.content.graphs.get(&graph_id).map(Self::graph_event_visibility).unwrap_or_else(|| PUBLIC_POLICY.into());
                self.emit_event(
                    JournalEventType::GraphResumed,
                    &inst_id,
                    None,
                    None,
                    Value::map([
                        ("graph_id", graph_id.as_str().into()),
                        ("issuer_id", issuer_id.unwrap_or("").into()),
                    ]),
                    vec![],
                    &vis,
                );
            }
            Some(InputType::CancelInstance) => {
                let inst_id = payload
                    .get("instance_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "instance_id must be a string"))?
                    .to_string();
                let reason = payload.get("reason").and_then(Value::as_str).unwrap_or("").to_string();
                let (graph_id, open_occs) = {
                    let inst = self.instances.get_mut(&inst_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {inst_id}")))?;
                    if inst.status.is_terminal() {
                        return Err(NexusError::new(ErrorCode::InvalidTransition, "cannot cancel terminal instance"));
                    }
                    inst.status = InstanceStatus::Cancelled;
                    let mut occs = Vec::new();
                    for o in inst.occurrences.values_mut() {
                        if !o.status.is_terminal() {
                            o.transition(OccurrenceStatus::Cancelled)?;
                            occs.push((o.occurrence_id.clone(), o.node_id.clone(), o.visibility_policy.clone(), o.exclusion_keys.clone(), o.request_ids.clone()));
                        }
                    }
                    (inst.graph_id.clone(), occs)
                };
                for (oid, nid, vis, keys, requests) in open_occs {
                    self.end_occurrence_holdings(&oid, &keys, &requests, RequestStatus::CancelRequested);
                    self.emit_event(
                        JournalEventType::NodeCancelled,
                        &inst_id,
                        Some(&nid),
                        Some(&oid),
                        Value::map([("occurrence_id", oid.as_str().into()), ("reason", reason.as_str().into())]),
                        vec![],
                        &vis,
                    );
                }
                let inst_holds: Vec<(String, String)> = self
                    .holds
                    .values()
                    .filter(|(i, _, _)| i == &inst_id)
                    .map(|(_, r, e)| (r.clone(), e.clone()))
                    .collect();
                for (r, e) in inst_holds {
                    self.release_hold(&inst_id, &r, &e);
                }
                self.touch_instance(&inst_id);
                let vis = self.content.graphs.get(&graph_id).map(Self::graph_event_visibility).unwrap_or_else(|| PUBLIC_POLICY.into());
                self.emit_event(
                    JournalEventType::GraphCancelled,
                    &inst_id,
                    None,
                    None,
                    Value::map([("graph_id", graph_id.as_str().into()), ("reason", reason.as_str().into())]),
                    vec![],
                    &vis,
                );
            }
            Some(InputType::CancelOccurrence) => {
                let inst_id = payload
                    .get("instance_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "instance_id must be a string"))?
                    .to_string();
                let occ_id = payload
                    .get("occurrence_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "occurrence_id must be a string"))?
                    .to_string();
                let reason = payload.get("reason").and_then(Value::as_str).unwrap_or("").to_string();
                let (nid, vis, keys, requests) = {
                    let inst = self.instances.get_mut(&inst_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {inst_id}")))?;
                    let occ = inst.occurrences.get_mut(&occ_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown occurrence {occ_id}")))?;
                    occ.transition(OccurrenceStatus::Cancelled)?;
                    (occ.node_id.clone(), occ.visibility_policy.clone(), occ.exclusion_keys.clone(), occ.request_ids.clone())
                };
                self.end_occurrence_holdings(&occ_id, &keys, &requests, RequestStatus::CancelRequested);
                self.touch_instance(&inst_id);
                self.emit_event(
                    JournalEventType::NodeCancelled,
                    &inst_id,
                    Some(&nid),
                    Some(&occ_id),
                    Value::map([("occurrence_id", occ_id.as_str().into()), ("reason", reason.as_str().into())]),
                    vec![],
                    &vis,
                );
            }
            Some(InputType::ReplaceBinding) => {
                // AT-11, OM-R01.T1: Explicit binding replacement enforcing replacement_allowed, binding_scope,
                // in-flight irreversible request guard (spec 11), cardinality, distinct_from, and live world eligibility.
                let (inst_id, role_id, new_ent, cause) = (s("instance_id"), s("role_id"), s("entity_id"), s("cause"));
                let arc_opt = payload.get("arc_id").and_then(Value::as_str).map(str::to_string);
                let tick = self.tick;
                let (graph_id, rdef) = {
                    let inst = self.instances.get(&inst_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {inst_id}")))?;
                    let g = self.content.graphs.get(&inst.graph_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown graph {}", inst.graph_id)))?;
                    let rdef = g.roles.get(&role_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown role {role_id}")))?.clone();
                    (inst.graph_id.clone(), rdef)
                };
                if !rdef.replacement_allowed {
                    return Err(NexusError::new(ErrorCode::NotAuthorised, format!("role {role_id} forbids replacement")));
                }
                if rdef.binding_scope == BindingScope::Occurrence {
                    return Err(NexusError::new(ErrorCode::InvalidTransition, format!("role {role_id} has occurrence scope and cannot be replaced at instance scope")));
                }
                if rdef.binding_scope == BindingScope::Arc && arc_opt.is_none() {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("arc-scoped role {role_id} requires \"arc_id\" for replacement")));
                }
                // Spec 11: "Do not substitute an entity after an irreversible request has been dispatched. Resolve or cancel that request first."
                if let Some(in_flight_req) = self.in_flight_dispatched_request_for_role(&inst_id, &role_id, arc_opt.as_deref()) {
                    return Err(NexusError::new(
                        ErrorCode::InvalidTransition,
                        format!("cannot substitute role {role_id} while request {in_flight_req} is dispatched/in-flight; resolve or cancel it first"),
                    ));
                }
                if rdef.min_cardinality > 1 || rdef.max_cardinality < 1 {
                    return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("role {role_id} takes {} to {} entities; a replacement binds one", rdef.min_cardinality, rdef.max_cardinality)));
                }
                if let Some(w) = world {
                    if rdef.require_available && w.entity_available(&new_ent) != Some(true) {
                        return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("role {role_id} replacement entity {new_ent} is unavailable")));
                    }
                    if let Some(why) = wrong_entity_type(w, &rdef, &new_ent) {
                        return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("role {role_id} replacement entity {new_ent} {why}")));
                    }
                    if let Some(fact) = &rdef.required_fact {
                        if w.observer_knows(&new_ent, fact) != Some(true) {
                            return Err(NexusError::new(
                                ErrorCode::PreconditionFailed,
                                format!("{}: role {role_id} replacement entity {new_ent} does not know required fact {fact}", reason::REQUIRED_FACT_NOT_KNOWN),
                            ));
                        }
                    }
                }
                let inst = self.instances.get_mut(&inst_id).unwrap();
                let g = &self.content.graphs[&graph_id];
                let clash = g.roles.values().filter(|r| r.id != role_id && (rdef.distinct_from.contains(&r.id) || r.distinct_from.contains(&role_id))).find(|r| {
                    let existing = match (r.binding_scope, arc_opt.as_deref()) {
                        (BindingScope::Instance, _) => inst.bindings.get(&r.id),
                        (BindingScope::Arc, Some(arc)) => inst.arc_bindings.get(arc).and_then(|m| m.get(&r.id)),
                        _ => None,
                    };
                    existing.map_or(false, |b| b.entities.contains(&new_ent))
                });
                if let Some(r) = clash {
                    return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("DISTINCT_FROM: {new_ent} is bound to {}, which role {role_id} must be distinct from", r.id)));
                }
                let old = match (rdef.binding_scope, arc_opt.as_deref()) {
                    (BindingScope::Arc, Some(arc)) => {
                        let map = inst.arc_bindings.entry(arc.to_string()).or_default();
                        let old = map.get(&role_id).map(|b| b.entities.clone()).unwrap_or_default();
                        let rec = map.entry(role_id.clone()).or_insert_with(|| BindingRecord {
                            role_id: role_id.clone(),
                            entities: Vec::new(),
                            replacement_history: Vec::new(),
                        });
                        rec.replacement_history.push((old.clone(), vec![new_ent.clone()], cause.clone(), tick));
                        rec.entities = vec![new_ent.clone()];
                        old
                    }
                    _ => {
                        let old = inst.bindings.get(&role_id).map(|b| b.entities.clone()).unwrap_or_default();
                        let rec = inst.bindings.entry(role_id.clone()).or_insert_with(|| BindingRecord {
                            role_id: role_id.clone(),
                            entities: Vec::new(),
                            replacement_history: Vec::new(),
                        });
                        rec.replacement_history.push((old.clone(), vec![new_ent.clone()], cause.clone(), tick));
                        rec.entities = vec![new_ent.clone()];
                        old
                    }
                };
                self.touch_instance(&inst_id);
                let vis = self.role_event_visibility(&inst_id, &role_id);
                self.emit_event(
                    JournalEventType::BindingReplaced,
                    &inst_id,
                    None,
                    None,
                    Value::map([
                        ("role_id", role_id.as_str().into()),
                        ("arc_id", arc_opt.as_deref().map_or(Value::Null, Value::from)),
                        ("old_entities", Value::List(old.iter().map(|e| e.as_str().into()).collect())),
                        ("new_entities", Value::List(vec![new_ent.as_str().into()])),
                        ("cause", cause.as_str().into()),
                        ("issuer_id", issuer_id.unwrap_or("").into()),
                    ]),
                    vec![],
                    &vis,
                );
                let hold = rdef.hold.clone();
                for e in old.iter().filter(|e| **e != new_ent) {
                    self.release_hold(&inst_id, &role_id, e);
                }
                if let Some(h) = hold {
                    self.place_hold(&inst_id, &role_id, &new_ent, &h);
                }
            }
            Some(InputType::IngestExternalEvent) => {
                return Err(NexusError::new(ErrorCode::InvalidTransition, "external events are merged during process_epoch via the gateway queue"));
            }
            None => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown input type {input_type:?}"))),
        }
        Ok(made)
    }

    fn hold_id(inst_id: &str, role_id: &str, entity: &str) -> String {
        format!("hold:{inst_id}:{role_id}:{entity}")
    }

    fn build_binding_references(&self, inst_id: &str, bindings: &BTreeMap<String, Vec<String>>) -> Vec<BindingReference> {
        let roles = self.instances.get(inst_id).and_then(|i| self.content.graphs.get(&i.graph_id)).map(|g| &g.roles);
        let provider_id = self.world_provider_id.as_deref().unwrap_or(&self.cfg.world_id);
        let world_id = &self.cfg.world_id;
        let mut refs = Vec::new();
        for (role_id, entities) in bindings {
            let entity_type = roles.and_then(|r| r.get(role_id)).map_or("", |d| d.entity_type.as_str());
            for entity_id in entities {
                refs.push(BindingReference {
                    role_id: role_id.clone(),
                    provider_id: provider_id.into(),
                    world_id: world_id.clone(),
                    entity_type: entity_type.into(),
                    entity_id: entity_id.clone(),
                });
            }
        }
        refs
    }

    fn world_request(&mut self, inst_id: &str, role_id: &str, entity: &str, action_type: &str, parameters: Value) {
        if self.analysis_mode {
            return;
        }
        let req_id = self.alloc_id("request");
        let payload_hash = json::hash(&parameters);
        let binding_references = self.build_binding_references(inst_id, &BTreeMap::from([(role_id.into(), vec![entity.into()])]));
        self.outbox.insert(
            req_id.clone(),
            ExternalRequest {
                request_id: req_id,
                instance_id: inst_id.into(),
                occurrence_id: String::new(),
                target_adapter: "world".into(),
                action_type: action_type.into(),
                parameters,
                payload_hash,
                binding_references,
                schema_version: ExternalRequest::SCHEMA_VERSION,
                expected_provider_revision: self.world_revision.clone(),
                created_tick: self.tick,
                deadline_tick: None,
                correlation_id: inst_id.into(),
                status: RequestStatus::Pending,
                result_payload: Value::Null,
                attempt: 1,
            },
        );
    }

    /// Asks the world to hold `entity` for a role (spec 11.2), once per instance, role and entity.
    fn place_hold(&mut self, inst_id: &str, role_id: &str, entity: &str, hold: &crate::schema::RoleHold) {
        let id = Self::hold_id(inst_id, role_id, entity);
        if self.holds.contains_key(&id) {
            return;
        }
        self.holds.insert(id.clone(), (inst_id.into(), role_id.into(), entity.into()));
        let mut params = vec![
            ("id", id.as_str().into()),
            ("entity", entity.into()),
            ("holder", format!("omen:{inst_id}").as_str().into()),
            ("refuses", Value::List(hold.refuses.iter().map(|r| r.as_str().into()).collect())),
        ];
        if !hold.reason.is_empty() {
            params.push(("reason", hold.reason.as_str().into()));
        }
        self.world_request(inst_id, role_id, entity, PLACE_HOLD, Value::map(params));
        let vis = self.role_event_visibility(inst_id, role_id);
        self.emit_event(JournalEventType::RoleHoldRequested, inst_id, None, None, Value::map([("role", role_id.into()), ("entity", entity.into()), ("hold", id.as_str().into())]), vec![], &vis);
    }

    fn release_hold(&mut self, inst_id: &str, role_id: &str, entity: &str) {
        let id = Self::hold_id(inst_id, role_id, entity);
        if self.holds.remove(&id).is_none() {
            return;
        }
        self.world_request(inst_id, role_id, entity, RELEASE_HOLD, Value::map([("hold", id.as_str().into()), ("holder", format!("omen:{inst_id}").as_str().into())]));
        let vis = self.role_event_visibility(inst_id, role_id);
        self.emit_event(JournalEventType::RoleHoldReleased, inst_id, None, None, Value::map([("role", role_id.into()), ("entity", entity.into()), ("hold", id.as_str().into())]), vec![], &vis);
    }

    /// Resolves the effective late-result disposition (node overrides graph, graph overrides domain) and applies
    /// it without overwriting any terminal occurrence (spec 16.2).
    fn apply_late_result(&mut self, inst_id: &str, node_id: Option<&str>, occ_id: Option<&str>, request_id: &str, req_status: &str) {
        let policy = self
            .instances
            .get(inst_id)
            .and_then(|inst| self.content.graphs.get(&inst.graph_id))
            .map(|g| {
                node_id
                    .and_then(|nid| g.nodes.get(nid))
                    .and_then(|n| n.late_result_policy.clone())
                    .or_else(|| g.late_result_policy.clone())
                    .unwrap_or_else(|| self.cfg.late_result_policy.clone())
            })
            .unwrap_or_else(|| self.cfg.late_result_policy.clone());
        let mut comp_req_id: Option<String> = None;
        if let LateResultPolicy::Compensate { target_adapter, action_type, parameters } = &policy {
            if !self.analysis_mode {
                let comp_id = self.alloc_id("request");
                let payload_hash = json::hash(parameters);
                let expected_provider_revision = if target_adapter == "world" { self.world_revision.clone() } else { None };
                let binding_references = self
                    .outbox
                    .get(request_id)
                    .map(|r| r.binding_references.clone())
                    .unwrap_or_default();
                self.outbox.insert(
                    comp_id.clone(),
                    ExternalRequest {
                        request_id: comp_id.clone(),
                        instance_id: inst_id.into(),
                        occurrence_id: String::new(),
                        target_adapter: target_adapter.clone(),
                        action_type: action_type.clone(),
                        parameters: parameters.clone(),
                        payload_hash,
                        binding_references,
                        schema_version: ExternalRequest::SCHEMA_VERSION,
                        expected_provider_revision,
                        created_tick: self.tick,
                        deadline_tick: None,
                        correlation_id: inst_id.into(),
                        status: RequestStatus::Pending,
                        result_payload: Value::Null,
                        attempt: 1,
                    },
                );
                comp_req_id = Some(comp_id);
            }
        }
        let late_payload = BTreeMap::from([
            ("request_id".into(), Value::from(request_id)),
            ("status".into(), Value::from(req_status)),
            ("disposition".into(), Value::from(policy.as_str())),
            ("compensation_request_id".into(), comp_req_id.as_deref().map_or(Value::Null, Value::from)),
        ]);
        let late_eid = self.emit_event(
            JournalEventType::RequestLateResult,
            inst_id,
            node_id,
            occ_id,
            Value::Map(late_payload.into()),
            vec![],
            PUBLIC_POLICY,
        );
        match policy {
            LateResultPolicy::JournalOnly | LateResultPolicy::Compensate { .. } => {}
            LateResultPolicy::SetGate { gate_id } => {
                if let Some(inst) = self.instances.get_mut(inst_id) {
                    inst.active_gates.insert(gate_id);
                    self.touch_instance(inst_id);
                }
            }
            LateResultPolicy::EstablishAssertion { proposition, perspective } => {
                let aid = self.alloc_id("assertion");
                let tick = self.tick;
                if let Some(inst) = self.instances.get_mut(inst_id) {
                    inst.assertions.insert(
                        aid.clone(),
                        AssertionRecord {
                            assertion_id: aid.clone(),
                            proposition: proposition.clone(),
                            perspective,
                            kind: AssertionKind::Belief,
                            supporting_refs: vec![late_eid.clone()],
                            creation_event_id: None,
                            active: true,
                            created_tick: tick,
                            supersedes: None,
                        },
                    );
                    self.touch_instance(inst_id);
                }
                let ev_id = self.emit_event(
                    JournalEventType::AssertionEstablished,
                    inst_id,
                    node_id,
                    occ_id,
                    Value::map([("assertion_id", aid.as_str().into()), ("proposition", proposition.as_str().into())]),
                    vec![late_eid],
                    PUBLIC_POLICY,
                );
                if let Some(a) = self.instances.get_mut(inst_id).and_then(|i| i.assertions.get_mut(&aid)) {
                    a.creation_event_id = Some(ev_id);
                }
            }
        }
    }

    fn resolve_occurrence_from_request_at(
        &mut self,
        inst_id: &str,
        occ_id: &str,
        request_id: &str,
        req_status: &str,
        world: Option<&dyn WorldView>,
    ) -> Result<()> {
        let (graph_id, node_id, bindings, is_term) = {
            let inst = self.instances.get(inst_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {inst_id}")))?;
            let occ = inst.occurrences.get(occ_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown occurrence {occ_id}")))?;
            (inst.graph_id.clone(), occ.node_id.clone(), occ.bindings.clone(), occ.status.is_terminal())
        };
        if is_term {
            self.apply_late_result(inst_id, Some(&node_id), Some(occ_id), request_id, req_status);
            return Ok(());
        }
        // A suspended occurrence keeps the result on its request and takes it when it is resumed (spec 12: a
        // suspended occurrence goes back to active before it resolves).
        if self.instances[inst_id].occurrences[occ_id].status == OccurrenceStatus::Suspended {
            return Ok(());
        }
        let content = self.content.clone();
        let node = &content.graphs[&graph_id].nodes[&node_id];
        // A result may arrive between epochs. Keep it pending when a decision
        // needs an answer from the next pinned world frontier.
        if world.is_none() {
            let (graph, node_row, _) = self.outcome_rows(inst_id, occ_id);
            if graph.nodes[node_row].outcome_world || (matches!(node.failure_policy, FailurePolicy::Substitute { .. }) && req_status != "completed") {
                return Ok(());
            }
        }
        let fallback_world;
        let eval_world = match world {
            Some(w) => w,
            None => {
                fallback_world = {
                    let mut w = crate::provider::ReferenceNarrativeWorld::new(&self.cfg.world_id);
                    w.tick = self.tick;
                    w
                };
                &fallback_world
            }
        };
        let Some((_, mut matched)) = self.match_outcomes(inst_id, occ_id, eval_world, Some(req_status), node)? else {
            return Ok(());
        };
        if matched.len() > 1 {
            if matched.iter().all(|o| o.order.is_some()) {
                matched.sort_by_key(|o| o.order.unwrap());
            } else {
                // AT-19: the result is kept on its request and resolution is suspended, no outcome committed (spec
                // 16.1: "If several conditions match without a declared order, emit AMBIGUOUS_OUTCOME and suspend
                // resolution"). The occurrence holds its own token, so no edge's resume takes it up again.
                let occ = self.instances.get_mut(inst_id).unwrap().occurrences.get_mut(occ_id).unwrap();
                occ.transition(OccurrenceStatus::Suspended)?;
                occ.suspension_tokens.insert(AMBIGUOUS_OUTCOME.into());
                self.emit_event(JournalEventType::OutcomeAmbiguous, inst_id, Some(&node_id), Some(occ_id), Value::map([("code", AMBIGUOUS_OUTCOME.into())]), vec![], PUBLIC_POLICY);
                return Ok(());
            }
        }
        if let Some(out) = matched.first() {
            let out_id = out.id.clone();
            let effects = out.effects.clone();
            let final_status = if req_status == "failed" { OccurrenceStatus::Failed } else { OccurrenceStatus::Resolved };
            let excl_keys = {
                let inst = self.instances.get_mut(inst_id).unwrap();
                let occ = inst.occurrences.get_mut(occ_id).unwrap();
                occ.transition(final_status)?;
                occ.outcome_id = Some(out_id.clone());
                *inst.node_terminal_counts.entry(node_id.clone()).or_insert(0) += 1;
                *inst.repeat_terminal_counts.entry(occ.repeat_key.clone()).or_insert(0) += 1;
                occ.exclusion_keys.clone()
            };
            for k in excl_keys {
                self.reservations.release(&k, occ_id);
            }
            self.apply_effects(inst_id, occ_id, &node_id, &effects, &bindings)?;
            let resolved = self.emit_event(JournalEventType::NodeResolved, inst_id, Some(&node_id), Some(occ_id), Value::map([("outcome", out_id.as_str().into())]), vec![], &node.visibility_policy);
            self.process_effect_edges(inst_id, occ_id, &resolved)?;
        } else if self.outbox.get(request_id).map_or(false, |r| r.status.is_terminal()) {
            self.apply_failure_policy(inst_id, occ_id, &node, request_id, req_status, world)?;
        }
        Ok(())
    }

    /// A finished request whose result matches no outcome (spec 16.1: "A result that matches no outcome shall use
    /// the configured default outcome or a defined failure policy"; 16.3: "If a provider rejects a committed request,
    /// record the rejection and resolve or retry under the node policy"; AT-24).
    /// Returns the request ID of any already-dispatched/acknowledged in-flight external request tied to `role_id`
    /// in `inst_id` (and optionally `arc_id`) (spec 11: "Do not substitute an entity after an irreversible request
    /// has been dispatched. Resolve or cancel that request first.").
    fn in_flight_dispatched_request_for_role(&self, inst_id: &str, role_id: &str, arc_id: Option<&str>) -> Option<String> {
        let inst = self.instances.get(inst_id)?;
        let graph = self.content.graphs.get(&inst.graph_id);
        for req in self.outbox.pending() {
            if req.instance_id != inst_id {
                continue;
            }
            if !matches!(req.status, RequestStatus::Dispatched | RequestStatus::Acknowledged) {
                continue;
            }
            if req.occurrence_id.is_empty() {
                continue;
            }
            let Some(occ) = inst.occurrences.get(&req.occurrence_id) else { continue };
            if occ.status.is_terminal() {
                continue;
            }
            if let Some(arc) = arc_id {
                if let Some(g) = graph {
                    if g.nodes.get(&occ.node_id).map_or(false, |n| n.arc_id != arc) {
                        continue;
                    }
                }
            }
            let touches_role = req.binding_references.iter().any(|br| br.role_id == role_id) || occ.bindings.contains_key(role_id);
            if touches_role {
                return Some(req.request_id.clone());
            }
        }
        None
    }

    fn apply_failure_policy(&mut self, inst_id: &str, occ_id: &str, node: &NodeDef, request_id: &str, req_status: &str, world: Option<&dyn WorldView>) -> Result<()> {
        let attempt = self.outbox[request_id].attempt;
        let policy = match &node.failure_policy {
            FailurePolicy::Retry { max_attempts } if attempt >= *max_attempts => FailurePolicy::Fail,
            FailurePolicy::Substitute { max_substitutions, .. } if attempt > *max_substitutions => FailurePolicy::Fail,
            p => p.clone(),
        };
        let (keys, requests, bindings) = {
            let occ = &self.instances[inst_id].occurrences[occ_id];
            (occ.exclusion_keys.clone(), occ.request_ids.clone(), occ.bindings.clone())
        };
        let ended = |dom: &mut Self, status: OccurrenceStatus, outcome: Option<&str>| -> Result<()> {
            let inst = dom.instances.get_mut(inst_id).unwrap();
            let occ = inst.occurrences.get_mut(occ_id).unwrap();
            occ.transition(status)?;
            occ.outcome_id = outcome.map(str::to_string);
            let key = occ.repeat_key.clone();
            *inst.node_terminal_counts.entry(node.id.clone()).or_insert(0) += 1;
            *inst.repeat_terminal_counts.entry(key).or_insert(0) += 1;
            dom.end_occurrence_holdings(occ_id, &keys, &requests, RequestStatus::CancelRequested);
            Ok(())
        };
        match policy {
            FailurePolicy::Fail => {
                ended(self, OccurrenceStatus::Failed, None)?;
                let payload = Value::map([("occurrence_id", occ_id.into()), ("request_id", request_id.into()), ("status", req_status.into())]);
                self.emit_event(JournalEventType::NodeFailed, inst_id, Some(&node.id), Some(occ_id), payload, vec![], &node.visibility_policy);
            }
            FailurePolicy::Retry { .. } => {
                // A new semantic attempt: the same action and parameters under a new request id (spec 16.2).
                let mut next = self.outbox[request_id].clone();
                next.request_id = self.alloc_id("request");
                next.attempt = attempt + 1;
                next.status = RequestStatus::Pending;
                next.result_payload = Value::Null;
                next.created_tick = self.tick;
                if next.target_adapter == "world" {
                    if let Some(rev) = &self.world_revision {
                        next.expected_provider_revision = Some(rev.clone());
                    }
                }
                let new_id = next.request_id.clone();
                self.outbox.insert(new_id.clone(), next);
                self.instances.get_mut(inst_id).unwrap().occurrences.get_mut(occ_id).unwrap().request_ids.push(new_id.clone());
                let payload = Value::map([("request_id", new_id.as_str().into()), ("previous_request_id", request_id.into()), ("attempt", (attempt as i64 + 1).into())]);
                self.emit_event(JournalEventType::RequestRetried, inst_id, Some(&node.id), Some(occ_id), payload, vec![], PUBLIC_POLICY);
            }
            FailurePolicy::Resolve { outcome } => {
                let effects = node.outcomes.iter().find(|o| o.id == outcome).map(|o| o.effects.clone()).unwrap_or_default();
                let status = if req_status == "completed" { OccurrenceStatus::Resolved } else { OccurrenceStatus::Failed };
                ended(self, status, Some(&outcome))?;
                self.apply_effects(inst_id, occ_id, &node.id, &effects, &bindings)?;
                let resolved = self.emit_event(JournalEventType::NodeResolved, inst_id, Some(&node.id), Some(occ_id), Value::map([("outcome", outcome.as_str().into())]), vec![], &node.visibility_policy);
                self.process_effect_edges(inst_id, occ_id, &resolved)?;
            }
            FailurePolicy::Suspend => {
                let occ = self.instances.get_mut(inst_id).unwrap().occurrences.get_mut(occ_id).unwrap();
                occ.transition(OccurrenceStatus::Suspended)?;
                occ.suspension_tokens.insert(FAILURE_POLICY_TOKEN.into());
                let payload = Value::map([("occurrence_id", occ_id.into()), ("token", FAILURE_POLICY_TOKEN.into())]);
                self.emit_event(JournalEventType::NodeSuspended, inst_id, Some(&node.id), Some(occ_id), payload, vec![], PUBLIC_POLICY);
            }
            FailurePolicy::Invalidate => {
                ended(self, OccurrenceStatus::Invalidated, None)?;
                let payload = Value::map([("occurrence_id", occ_id.into()), ("condition", Value::Null), ("edge_id", Value::Null)]);
                self.emit_event(JournalEventType::NodeInvalidated, inst_id, Some(&node.id), Some(occ_id), payload, vec![], &node.visibility_policy);
            }
            FailurePolicy::Substitute { role, .. } => {
                let graph_id = self.instances[inst_id].graph_id.clone();
                let g = self.content.graphs[&graph_id].clone();
                let target_role = if !role.is_empty() {
                    Some(role.clone())
                } else {
                    self.outbox[request_id]
                        .binding_references
                        .first()
                        .map(|b| b.role_id.clone())
                        .or_else(|| node.roles.iter().find(|r| g.roles.get(*r).map_or(false, |d| d.replacement_allowed)).cloned())
                };
                let substituted = (|| -> Option<(String, Vec<String>, Vec<String>)> {
                    let rid = target_role?;
                    let rdef = g.roles.get(&rid)?;
                    if !rdef.replacement_allowed {
                        return None;
                    }
                    let arc_opt = (rdef.binding_scope == BindingScope::Arc).then_some(node.arc_id.as_str());
                    if self.in_flight_dispatched_request_for_role(inst_id, &rid, arc_opt).is_some() {
                        return None;
                    }
                    let w = world?;
                    let inst = &self.instances[inst_id];
                    let occ = &inst.occurrences[occ_id];
                    let old_ents = occ.bindings.get(&rid).cloned().unwrap_or_default();
                    let mut excluded: BTreeSet<String> = old_ents.iter().cloned().collect();
                    for prev_req_id in &occ.request_ids {
                        if let Some(pr) = self.outbox.get(prev_req_id) {
                            for br in &pr.binding_references {
                                if br.role_id == rid {
                                    excluded.insert(br.entity_id.clone());
                                }
                            }
                        }
                    }
                    for other in g.roles.values().filter(|o| o.id != rid && (rdef.distinct_from.contains(&o.id) || o.distinct_from.contains(&rid))) {
                        if let Some(ents) = occ.bindings.get(&other.id) {
                            excluded.extend(ents.iter().cloned());
                        }
                        if let Some(rec) = match other.binding_scope {
                            BindingScope::Instance => inst.bindings.get(&other.id),
                            BindingScope::Arc => inst.arc_bindings.get(&node.arc_id).and_then(|m| m.get(&other.id)),
                            BindingScope::Occurrence => None,
                        } {
                            excluded.extend(rec.entities.iter().cloned());
                        }
                    }
                    let mut cands = w.entities_of_type(&rdef.entity_type);
                    cands.sort();
                    let eligible: Vec<String> = cands
                        .into_iter()
                        .filter(|c| {
                            !excluded.contains(c)
                                && (!rdef.require_available || w.entity_available(c) == Some(true))
                                && wrong_entity_type(w, rdef, c).is_none()
                                && rdef.required_fact.as_deref().map_or(true, |f| w.observer_knows(c, f) == Some(true))
                        })
                        .collect();
                    if eligible.len() < rdef.min_cardinality {
                        return None;
                    }
                    let take_n = rdef.min_cardinality.max(1).min(rdef.max_cardinality);
                    let new_ents: Vec<String> = eligible.into_iter().take(take_n).collect();
                    Some((rid, old_ents, new_ents))
                })();
                match substituted {
                    Some((rid, old_ents, new_ents)) => {
                        let rdef = g.roles[&rid].clone();
                        let tick = self.tick;
                        let new_bindings = {
                            let inst = self.instances.get_mut(inst_id).unwrap();
                            match rdef.binding_scope {
                                BindingScope::Instance => {
                                    let rec = inst.bindings.entry(rid.clone()).or_insert_with(|| BindingRecord {
                                        role_id: rid.clone(),
                                        entities: Vec::new(),
                                        replacement_history: Vec::new(),
                                    });
                                    rec.replacement_history.push((old_ents.clone(), new_ents.clone(), "FAILURE_SUBSTITUTION".into(), tick));
                                    rec.entities = new_ents.clone();
                                }
                                BindingScope::Arc => {
                                    let rec = inst
                                        .arc_bindings
                                        .entry(node.arc_id.clone())
                                        .or_default()
                                        .entry(rid.clone())
                                        .or_insert_with(|| BindingRecord {
                                            role_id: rid.clone(),
                                            entities: Vec::new(),
                                            replacement_history: Vec::new(),
                                        });
                                    rec.replacement_history.push((old_ents.clone(), new_ents.clone(), "FAILURE_SUBSTITUTION".into(), tick));
                                    rec.entities = new_ents.clone();
                                }
                                BindingScope::Occurrence => {}
                            }
                            let occ = inst.occurrences.get_mut(occ_id).unwrap();
                            occ.bindings.insert(rid.clone(), new_ents.clone());
                            occ.bindings.clone()
                        };
                        let vis = self.role_event_visibility(inst_id, &rid);
                        self.emit_event(
                            JournalEventType::BindingReplaced,
                            inst_id,
                            Some(&node.id),
                            Some(occ_id),
                            Value::map([
                                ("role_id", rid.as_str().into()),
                                ("arc_id", if rdef.binding_scope == BindingScope::Arc { node.arc_id.as_str().into() } else { Value::Null }),
                                ("old_entities", Value::List(old_ents.iter().map(|e| e.as_str().into()).collect())),
                                ("new_entities", Value::List(new_ents.iter().map(|e| e.as_str().into()).collect())),
                                ("cause", "FAILURE_SUBSTITUTION".into()),
                                ("issuer_id", "".into()),
                            ]),
                            vec![],
                            &vis,
                        );
                        for e in old_ents.iter().filter(|e| !new_ents.contains(e)) {
                            self.release_hold(inst_id, &rid, e);
                        }
                        if let Some(h) = &rdef.hold {
                            for e in &new_ents {
                                self.place_hold(inst_id, &rid, e, h);
                            }
                        }
                        let mut next = self.outbox[request_id].clone();
                        next.request_id = self.alloc_id("request");
                        next.attempt = attempt + 1;
                        next.status = RequestStatus::Pending;
                        next.result_payload = Value::Null;
                        next.created_tick = self.tick;
                        if let Value::Map(m) = &mut next.parameters {
                            if let Some(first_new) = new_ents.first() {
                                if m.contains_key("actor_id") {
                                    m.insert("actor_id".into(), Value::from(first_new.as_str()));
                                }
                            }
                        }
                        next.payload_hash = json::hash(&next.parameters);
                        next.binding_references = self.build_binding_references(inst_id, &new_bindings);
                        if next.target_adapter == "world" {
                            if let Some(rev) = &self.world_revision {
                                next.expected_provider_revision = Some(rev.clone());
                            }
                        }
                        let new_id = next.request_id.clone();
                        self.outbox.insert(new_id.clone(), next);
                        self.instances.get_mut(inst_id).unwrap().occurrences.get_mut(occ_id).unwrap().request_ids.push(new_id.clone());
                        let payload = Value::map([
                            ("request_id", new_id.as_str().into()),
                            ("previous_request_id", request_id.into()),
                            ("attempt", (attempt as i64 + 1).into()),
                        ]);
                        self.emit_event(JournalEventType::RequestRetried, inst_id, Some(&node.id), Some(occ_id), payload, vec![], PUBLIC_POLICY);
                    }
                    None => {
                        ended(self, OccurrenceStatus::Failed, None)?;
                        let payload = Value::map([("occurrence_id", occ_id.into()), ("request_id", request_id.into()), ("status", req_status.into())]);
                        self.emit_event(JournalEventType::NodeFailed, inst_id, Some(&node.id), Some(occ_id), payload, vec![], &node.visibility_policy);
                    }
                }
            }
        }
        Ok(())
    }

    /// The effect edges from a committed outcome (spec 10: "Process effect edges once for each matching committed
    /// source occurrence and edge ID. Record their idempotency keys."): each edge whose source is the occurrence's
    /// node and whose outcome filter its outcome matches, once under `edge id|occurrence id`, recorded as
    /// `edge.processed` with `cause` (the event that committed the outcome) and what it changed after it.
    fn process_effect_edges(&mut self, iid: &str, occ_id: &str, cause: &str) -> Result<()> {
        let (graph_id, node_id, outcome) = {
            let inst = &self.instances[iid];
            let occ = &inst.occurrences[occ_id];
            (inst.graph_id.clone(), occ.node_id.clone(), occ.outcome_id.clone())
        };
        let compiled = self.instances.compiled.clone();
        let content = self.content.clone();
        let graph_row = self.instances.graph_row_of(self.instances.row_of_text(iid).unwrap());
        let graph = compiled.graph(graph_row).unwrap();
        let source = graph.node(self.instances.names.find(&node_id).unwrap()).unwrap();
        let outcome = outcome.as_deref().and_then(|id| self.instances.names.find(id));
        for &edge in &source.effects {
            let required = graph.edges[edge as usize].source_outcome;
            if required != Label::NONE && Some(required) != outcome { continue; }
            let e = &content.graphs[&graph_id].edges[edge as usize];
            let targets = match e.instance_scope {
                EdgeScope::Instance => vec![iid.to_string()],
                EdgeScope::Graph => {
                    self.instances.sync();
                    let names = &self.instances.names;
                    let mut ids: Vec<_> = self.instances.view().of_graph(graph_row)
                        .filter(|r| !r.status.is_terminal() || names.name(r.id) == iid)
                        .map(|r| names.text(r.id)).collect();
                    ids.sort_unstable();
                    ids
                }
            };
            for tid in targets {
                self.apply_effect_edge(iid, occ_id, &tid, &node_id, e, cause)?;
            }
        }
        Ok(())
    }

    /// One effect edge, for the committed source occurrence `occ_id` of instance `iid`, acting in instance `tid`
    /// (the same instance unless the edge is graph-scoped): once for the edge and the source occurrence, recorded in
    /// `tid`'s idempotency keys (a graph-scoped key names the source instance too), and on the target occurrences
    /// the edge's binding correlation names (spec 10).
    fn apply_effect_edge(&mut self, iid: &str, occ_id: &str, tid: &str, node_id: &str, e: &EdgeDef, cause: &str) -> Result<()> {
        let key = match e.instance_scope {
            EdgeScope::Instance => format!("{}|{occ_id}", e.id),
            EdgeScope::Graph => format!("{}|{iid}|{occ_id}", e.id),
        };
        if !self.instances.get_mut(tid).unwrap().processed_edge_keys.insert(key) {
            return Ok(());
        }
        self.touch_instance(tid);
        self.revision += 1;
        // The target's occurrences the correlation names: the open ones the edge acts on, and the latest of them that
        // committed an outcome and the event that committed it (what a recontextualization links to).
        let (open_targets, target_resolved) = {
            let graph = &self.content.graphs[&self.instances[tid].graph_id];
            let key_roles = e.key_roles(graph);
            let source_bindings = &self.instances[iid].occurrences[occ_id].bindings;
            let t_inst = &self.instances[tid];
            let mut all: Vec<&Occurrence> = t_inst.occurrences.values().filter(|o| o.node_id == e.target_node).collect();
            all.sort_by_key(|o| (o.selected_tick, id_number(&o.occurrence_id)));
            let named: Vec<&Occurrence> = match e.effective_correlation() {
                BindingCorrelation::Any | BindingCorrelation::Latest => all.clone(),
                BindingCorrelation::SameBindingKey { .. } => all.iter().copied().filter(|o| key_roles.iter().all(|r| o.bindings.get(r) == source_bindings.get(r))).collect(),
                BindingCorrelation::Occurrence { ordinal } => all.get(*ordinal as usize - 1).copied().into_iter().collect(),
            };
            let named_ids: BTreeSet<&str> = named.iter().map(|o| o.occurrence_id.as_str()).collect();
            let mut open: Vec<String> = t_inst.occurrences.values().filter(|o| named_ids.contains(o.occurrence_id.as_str()) && !o.status.is_terminal()).map(|o| o.occurrence_id.clone()).collect();
            if *e.effective_correlation() == BindingCorrelation::Latest {
                open.sort_by_key(|o| id_number(o));
                open = open.pop().into_iter().collect();
            }
            let resolved = named.iter().rfind(|o| o.status.is_terminal() && o.outcome_id.is_some()).map(|o| o.occurrence_id.clone());
            (open, resolved)
        };
        // A correlation names occurrences, not the node: only the edge with none held the node whole.
        let node_wide = matches!(e.effective_correlation(), BindingCorrelation::Any);
        let target_event = target_resolved.as_ref().and_then(|o| {
            self.journal.iter().rev().find(|ev| ev.occurrence_id.as_deref() == Some(o.as_str()) && matches!(ev.event_type.as_str(), "node.resolved" | "node.expired")).map(|ev| ev.event_id.clone())
        });
        let mut causes = vec![cause.to_string()];
        if e.kind == EdgeKind::Recontextualizes {
            causes.extend(target_event.clone());
        }
        let mut payload = BTreeMap::from([
            ("edge_id".into(), Value::from(e.id.as_str())),
            ("kind".into(), Value::from(e.kind.as_str())),
            ("source_occurrence_id".into(), Value::from(occ_id)),
            ("target_node".into(), Value::from(e.target_node.as_str())),
        ]);
        if tid != iid {
            payload.insert("source_instance_id".into(), iid.into());
        }
        let processed = self.emit_event(JournalEventType::EdgeProcessed, tid, Some(&e.target_node), None, Value::Map(payload.into()), causes, PUBLIC_POLICY);
        match e.kind {
            EdgeKind::Escalates => {
                *self.instances.get_mut(tid).unwrap().urgency_adjustments.entry(e.target_node.clone()).or_insert(0) += e.urgency_delta;
            }
            EdgeKind::Invalidates => {
                for t in open_targets {
                    let (keys, requests, visibility) = {
                        let occ = self.instances.get_mut(tid).unwrap().occurrences.get_mut(&t).unwrap();
                        occ.transition(OccurrenceStatus::Invalidated)?;
                        (occ.exclusion_keys.clone(), occ.request_ids.clone(), occ.visibility_policy.clone())
                    };
                    self.end_occurrence_holdings(&t, &keys, &requests, RequestStatus::CancelRequested);
                    let payload = Value::map([("occurrence_id", t.as_str().into()), ("condition", Value::Null), ("edge_id", e.id.as_str().into())]);
                    self.emit_event(JournalEventType::NodeInvalidated, tid, Some(&e.target_node), Some(&t), payload, vec![processed.clone()], &visibility);
                }
            }
            EdgeKind::Suspends => {
                let token = e.token_or_target().to_string();
                let inst = self.instances.get_mut(tid).unwrap();
                if node_wide {
                    inst.node_suspensions.entry(e.target_node.clone()).or_default().insert(token.clone());
                }
                let mut suspended = Vec::new();
                for t in &open_targets {
                    let occ = inst.occurrences.get_mut(t).unwrap();
                    occ.suspension_tokens.insert(token.clone());
                    if occ.status == OccurrenceStatus::Active {
                        occ.transition(OccurrenceStatus::Suspended)?;
                        suspended.push(t.clone());
                    }
                }
                for t in suspended {
                    let payload = Value::map([("occurrence_id", t.as_str().into()), ("token", token.as_str().into())]);
                    self.emit_event(JournalEventType::NodeSuspended, tid, Some(&e.target_node), Some(&t), payload, vec![processed.clone()], PUBLIC_POLICY);
                }
            }
            EdgeKind::Resumes => {
                let token = e.token_or_target().to_string();
                let inst = self.instances.get_mut(tid).unwrap();
                if node_wide {
                    if let Some(tokens) = inst.node_suspensions.get_mut(&e.target_node) {
                        tokens.remove(&token);
                        if tokens.is_empty() {
                            inst.node_suspensions.remove(&e.target_node);
                        }
                    }
                }
                let mut resumed = Vec::new();
                for t in &open_targets {
                    let occ = inst.occurrences.get_mut(t).unwrap();
                    occ.suspension_tokens.remove(&token);
                    if occ.status == OccurrenceStatus::Suspended && occ.suspension_tokens.is_empty() {
                        occ.transition(OccurrenceStatus::Active)?;
                        resumed.push(t.clone());
                    }
                }
                for t in resumed {
                    let payload = Value::map([("occurrence_id", t.as_str().into()), ("token", token.as_str().into())]);
                    self.emit_event(JournalEventType::NodeResumed, tid, Some(&e.target_node), Some(&t), payload, vec![processed.clone()], PUBLIC_POLICY);
                    // A result that came while it was suspended is taken now.
                    let answered = self.instances[tid].occurrences[&t]
                        .request_ids
                        .last()
                        .and_then(|r| self.outbox.get(r))
                        .filter(|r| r.status.is_terminal())
                        .map(|r| (r.request_id.clone(), r.status.as_str().to_string()));
                    if let Some((request_id, status)) = answered {
                        self.resolve_occurrence_from_request_at(tid, &t, &request_id, &status, None)?;
                    }
                }
            }
            EdgeKind::Resolves => {
                // Validation holds the edge to an obligation of the graph and a source outcome it permits.
                let (Some(ob_def), Some(disposition)) = (e.token.clone(), e.source_outcome.clone()) else { return Ok(()) };
                let status = e.obligation_status.unwrap_or(ObligationStatus::Fulfilled);
                let inst = self.instances.get_mut(tid).unwrap();
                let target = inst
                    .obligations
                    .values()
                    .filter(|o| o.definition_id == ob_def && !o.status.is_terminal())
                    .min_by_key(|o| (o.created_tick, id_number(&o.obligation_id)))
                    .map(|o| o.obligation_id.clone());
                if let Some(ob_id) = target {
                    let ob = inst.obligations.get_mut(&ob_id).unwrap();
                    ob.status = status;
                    ob.disposition = Some(disposition.clone());
                    inst.terminal_outcome = Some(disposition.clone());
                    let payload = Value::map([("obligation_id", ob_id.as_str().into()), ("disposition", disposition.as_str().into())]);
                    self.emit_event(JournalEventType::ObligationDisposed, tid, None, None, payload, vec![processed.clone()], PUBLIC_POLICY);
                }
            }
            EdgeKind::Recontextualizes => {
                // With a token the edge makes the new interpretation itself, linked to the one the target's
                // occurrence established; the earlier one is kept, no longer current (spec 18: "A new
                // interpretation shall reference the previous assertion"). With none, the interpretation is
                // the source's own, and the edge records the link to the target's event.
                let Some(proposition) = e.token.clone() else { return Ok(()) };
                let previous = target_resolved.as_ref().and_then(|t| {
                    let established: Vec<String> = self
                        .journal
                        .iter()
                        .filter(|ev| ev.occurrence_id.as_deref() == Some(t.as_str()) && matches!(ev.event_type.as_str(), "assertion.established" | "assertion.reinterpreted"))
                        .filter_map(|ev| ev.payload.get("assertion_id").and_then(Value::as_str).map(str::to_string))
                        .collect();
                    established.into_iter().rev().find(|a| self.instances[tid].assertions.get(a).map_or(false, |r| r.active))
                });
                let aid = self.alloc_id("assertion");
                let tick = self.tick;
                let inst = self.instances.get_mut(tid).unwrap();
                if let Some(prev) = &previous {
                    inst.assertions.get_mut(prev).unwrap().active = false;
                }
                inst.assertions.insert(
                    aid.clone(),
                    AssertionRecord {
                        assertion_id: aid.clone(),
                        proposition: proposition.clone(),
                        perspective: "narrator".into(),
                        kind: AssertionKind::Belief,
                        supporting_refs: Vec::new(),
                        creation_event_id: None,
                        active: true,
                        created_tick: tick,
                        supersedes: previous,
                    },
                );
                let mut why = vec![processed.clone()];
                why.extend(target_event);
                // The source occurrence belongs to `iid`: in another instance the interpretation is the target node's.
                let (node, occ) = if tid == iid { (node_id, Some(occ_id)) } else { (e.target_node.as_str(), None) };
                let ev_id = self.emit_event(JournalEventType::AssertionReinterpreted, tid, Some(node), occ, Value::map([("assertion_id", aid.as_str().into()), ("proposition", proposition.as_str().into())]), why, PUBLIC_POLICY);
                if let Some(a) = self.instances.get_mut(tid).and_then(|i| i.assertions.get_mut(&aid)) {
                    a.creation_event_id = Some(ev_id);
                }
            }
            EdgeKind::Requires | EdgeKind::Enables | EdgeKind::Excludes => {}
        }
        Ok(())
    }

    /// What an occurrence that has ended without a result holds is let go: its exclusion keys, and its requests that
    /// are still open take `status` (expired with a deadline; cancel requested when the occurrence is invalidated,
    /// since what the receiver did is not assumed undone, spec 12.2).
    fn end_occurrence_holdings(&mut self, occ_id: &str, keys: &[String], requests: &[String], status: RequestStatus) {
        for k in keys {
            self.reservations.release(k, occ_id);
        }
        for r in requests {
            if let Some(req) = self.outbox.get_mut(r).filter(|req| !req.status.is_terminal()) {
                req.status = status;
            }
        }
    }

    /// Runs one bounded narrative epoch against the committed world frontier (spec 19.1).
    /// When an earlier epoch left unfinished work at an older frontier, attempts to resume that unfinished epoch
    /// against the provider's historical frontier via `WorldView::at_frontier` (spec 19.1) before processing the
    /// newer frontier; if the provider cannot serve the older frontier (`STALE_CURSOR`, `UNSUPPORTED`, etc.),
    /// restarts the uncommitted evaluation at the newer frontier and records the reason in `epoch.restarted` (spec 20).
    pub fn process_epoch(&mut self, world: &dyn WorldView, work_budget: usize) -> Result<EpochResult> {
        world.check_frontier_available()?;
        if world.supports_snapshot_restart() {
            const MAX_SNAPSHOT_RESTARTS: usize = 3;
            let mut recorded_restarts: Vec<Value> = Vec::new();
            for _attempt in 0..MAX_SNAPSHOT_RESTARTS {
                let pinned = world.snapshot_for_epoch()?;
                let backup = self.back_up();
                let view: &dyn WorldView = match pinned.as_deref() {
                    Some(p) => p,
                    None => world,
                };
                let old_frontier = (view.tick(), view.revision(), view.cursor());
                let result = self.dispatch_epoch(view, work_budget);
                let expired = view.snapshot_expired_reason().or_else(|| match &result {
                    Err(e) if e.code == ErrorCode::StaleCursor && pinned.is_some() => Some("STALE_CURSOR".into()),
                    _ => None,
                });
                if let Some(reason) = expired {
                    // Spec 20: "The CNG shall not combine data from different revisions in one evaluation.
                    // If the snapshot expires, restart the uncommitted evaluation at a new frontier and record the restart."
                    self.take_back(backup);
                    world.check_frontier_available()?;
                    let (to_tick, to_rev, to_cursor) = (world.tick(), world.revision(), world.cursor());
                    let token = format!("snapshot:{}:{}:{}:{}", old_frontier.0, old_frontier.1, old_frontier.2, self.revision);
                    recorded_restarts.push(Value::map([
                        ("token", token.as_str().into()),
                        ("from_tick", old_frontier.0.into()),
                        ("from_revision", (old_frontier.1 as i64).into()),
                        ("from_cursor", (old_frontier.2 as i64).into()),
                        ("to_tick", to_tick.into()),
                        ("to_revision", (to_rev as i64).into()),
                        ("to_cursor", (to_cursor as i64).into()),
                        ("reason", reason.as_str().into()),
                    ]));
                    continue;
                }
                let result = match result {
                    Ok(r) => r,
                    Err(e) => {
                        self.take_back(backup);
                        return Err(e);
                    }
                };
                self.unshortened = None;
                let domain_id = self.cfg.domain_id.clone();
                for payload in recorded_restarts {
                    self.emit_event(JournalEventType::EpochRestarted, &domain_id, None, None, payload, vec![], PUBLIC_POLICY);
                }
                if cfg!(debug_assertions) {
                    self.check_invariants()?;
                }
                return Ok(result);
            }
            return Err(NexusError::new(
                ErrorCode::StaleCursor,
                "provider snapshot expired repeatedly during epoch evaluation",
            ));
        }
        let before = (world.tick(), world.revision(), world.cursor());
        let result = self.dispatch_epoch(world, work_budget);
        Self::world_unchanged(world, before, "processed an epoch")?;
        let result = result?;
        if cfg!(debug_assertions) {
            self.check_invariants()?;
        }
        Ok(result)
    }

    fn dispatch_epoch(&mut self, world: &dyn WorldView, work_budget: usize) -> Result<EpochResult> {
        if let Some(c) = self.continuation.clone() {
            let at_same = (c.tick, c.world_revision, c.world_cursor, c.world_provider_revision.as_str())
                == (world.tick(), world.revision(), world.cursor(), world.provider_revision().as_str());
            if !at_same {
                let old_frontier = nexus::Frontier {
                    revision: nexus::Revision(c.world_provider_revision.clone()),
                    cursor: c.world_cursor,
                    tick: c.tick,
                };
                match world.at_frontier(&old_frontier) {
                    Ok(hist_view) => {
                        let resumed = self.run_epoch(&*hist_view, work_budget, None)?;
                        if resumed.work_limit_reached || resumed.history_gap {
                            return Ok(resumed);
                        }
                        let rem = work_budget.saturating_sub(resumed.occurrences_selected);
                        if rem == 0 {
                            return Ok(resumed);
                        }
                        let mut next = self.run_epoch(world, rem, None)?;
                        next.events_processed += resumed.events_processed;
                        next.occurrences_selected += resumed.occurrences_selected;
                        next.requests_created += resumed.requests_created;
                        return Ok(next);
                    }
                    Err(e) => {
                        return self.run_epoch(world, work_budget, Some(e.code.as_str()));
                    }
                }
            }
        }
        self.run_epoch(world, work_budget, None)
    }

    fn run_epoch(&mut self, world: &dyn WorldView, work_budget: usize, restart_reason: Option<&str>) -> Result<EpochResult> {
        if world.world_id() != self.cfg.world_id {
            return Err(NexusError::new(ErrorCode::IncompatibleVersion, "world_id mismatch"));
        }
        self.tick = world.tick();
        self.last_epoch_work = EpochWork::default();
        let indexed = self.cfg.indexed_routing;

        // Step 1-3: read the committed inputs after the cursor; a gap in them stops the epoch here, the cursor
        // where it was and nothing else done (spec 19.1 step 2, 20; AT-33). The cursor is the view's: a page may
        // advance past events the observer may not read, which is not a gap (NEXUS §10, I-16).
        // Read all pages of committed events up to the world frontier using the view's page size (spec 19.1 step 2, 28).
        let mut world_events: Vec<nexus::Event> = Vec::new();
        let mut next_cursor = self.world_cursor;
        let target_cursor = world.cursor();
        loop {
            let (page, advanced) = match world.events_page_since(next_cursor) {
                Err(e) if e.code == ErrorCode::HistoryGap => {
                    return Ok(EpochResult {
                        tick: self.tick,
                        revision: self.revision,
                        events_processed: 0,
                        occurrences_selected: 0,
                        requests_created: 0,
                        work_limit_reached: false,
                        history_gap: true,
                        deferred: Deferred::default(),
                        continuation: self.continuation().map(str::to_string),
                        merge_rule: INPUT_MERGE_RULE.into(),
                        merged_gateway_sequences: Vec::new(),
                    });
                }
                other => other?,
            };
            let progressed = advanced > next_cursor;
            world_events.extend(page);
            next_cursor = advanced;
            if !progressed || next_cursor >= target_cursor {
                break;
            }
        }
        // The work an earlier epoch's limit left (spec 19.1): resumed at its own frontier, or restarted at this newer
        // one with the restart recorded (spec 20). Either way it is this epoch's work now. The record is the
        // domain's own, under the domain's id.
        if let Some(c) = self.continuation.take() {
            let (tick, revision, cursor, prev_rev) = (world.tick(), world.revision(), world.cursor(), world.provider_revision());
            if (c.tick, c.world_revision, c.world_cursor, c.world_provider_revision.as_str()) == (tick, revision, cursor, prev_rev.as_str()) {
                let domain_id = self.cfg.domain_id.clone();
                self.emit_event(JournalEventType::EpochResumed, &domain_id, None, None, Value::map([("token", c.token.as_str().into())]), vec![], PUBLIC_POLICY);
            } else {
                let reason = restart_reason.unwrap_or("FRONTIER_ADVANCED");
                let payload = Value::map([
                    ("token", c.token.as_str().into()),
                    ("from_tick", c.tick.into()),
                    ("from_revision", (c.world_revision as i64).into()),
                    ("from_cursor", (c.world_cursor as i64).into()),
                    ("to_tick", tick.into()),
                    ("to_revision", (revision as i64).into()),
                    ("to_cursor", (cursor as i64).into()),
                    ("reason", reason.into()),
                ]);
                let domain_id = self.cfg.domain_id.clone();
                self.emit_event(JournalEventType::EpochRestarted, &domain_id, None, None, payload, vec![], PUBLIC_POLICY);
            }
        }
        self.world_cursor = next_cursor;
        self.world_revision = Some(world.provider_revision());
        let pid = world.provider_id();
        self.world_provider_id = (pid != self.cfg.world_id).then(|| pid.to_string());
        let max_sel = work_budget.min(self.cfg.max_occurrences_per_epoch);

        // Step 4a: Evaluate declared graph-level activation triggers (OM-01.T1–T3) on world events in provider sequence.
        let mut activations_pending = self.evaluate_graph_triggers(world, &world_events, max_sel)?;

        // Step 4b: put the committed world events, in provider sequence, to the instances (spec 9.3, 19.2).
        self.last_epoch_work.routing_checks = self.route_events(&world_events, indexed);

        // Step 4b1: Merge rule (spec 19.2): at one frontier, apply world events in provider sequence (above),
        // then queued host inputs (and ingested external events) in durable gateway sequence, then deadlines (below).
        let mut merged_gateway_sequences: Vec<u64> = Vec::new();
        let mut events_processed = world_events.len();
        if !self.pending_gateway_inputs.is_empty() {
            let mut queued = std::mem::take(&mut self.pending_gateway_inputs);
            queued.sort_by_key(|q| q.gateway_sequence);
            let world_seqs: Vec<Value> = world_events.iter().map(|e| (e.sequence as i64).into()).collect();
            let gw_seqs: Vec<Value> = queued.iter().map(|q| (q.gateway_sequence as i64).into()).collect();
            for q in &queued {
                merged_gateway_sequences.push(q.gateway_sequence);
            }
            let domain_id = self.cfg.domain_id.clone();
            self.emit_event(
                JournalEventType::EpochMerged,
                &domain_id,
                None,
                None,
                Value::map([
                    ("merge_rule", INPUT_MERGE_RULE.into()),
                    ("world_event_sequences", Value::List(world_seqs)),
                    ("gateway_input_sequences", Value::List(gw_seqs)),
                    ("deadlines_after_inputs", true.into()),
                ]),
                vec![],
                PUBLIC_POLICY,
            );
            for q in queued {
                if q.input_type == InputType::IngestExternalEvent.as_str() {
                    let ev = self.build_ingested_event(&q)?;
                    let slice = [ev];
                    activations_pending |= self.evaluate_graph_triggers(world, &slice, max_sel)?;
                    self.last_epoch_work.routing_checks += self.route_events(&slice, indexed);
                    events_processed += 1;
                    self.revision += 1;
                    let mut receipt = Receipt::new(&q.command_id, Status::Completed);
                    receipt.authority_revision = Some(format!("r{}", self.revision));
                    receipt.details = Value::map([
                        ("gateway_sequence", (q.gateway_sequence as i64).into()),
                        ("merge_rule", INPUT_MERGE_RULE.into()),
                    ]);
                    self.input_receipts.insert(
                        &q.command_id,
                        StoredInputReceipt { payload_hash: q.payload_hash, receipt },
                    );
                } else {
                    match self.execute_input_body(&q.input_type, q.issuer_id.as_deref(), &q.payload, Some(world)) {
                        Ok(made) => {
                            self.revision += 1;
                            let mut receipt = Receipt::new(&q.command_id, Status::Completed);
                            receipt.message = made;
                            receipt.authority_revision = Some(format!("r{}", self.revision));
                            receipt.details = Value::map([
                                ("gateway_sequence", (q.gateway_sequence as i64).into()),
                                ("merge_rule", INPUT_MERGE_RULE.into()),
                            ]);
                            self.input_receipts.insert(
                                &q.command_id,
                                StoredInputReceipt { payload_hash: q.payload_hash, receipt },
                            );
                        }
                        Err(e) => {
                            let mut receipt = Receipt::new(&q.command_id, Status::Rejected);
                            receipt.message = format!("{}: {}", e.code.as_str(), e.message);
                            receipt.authority_revision = Some(format!("r{}", self.revision));
                            receipt.details = Value::map([
                                ("gateway_sequence", (q.gateway_sequence as i64).into()),
                                ("merge_rule", INPUT_MERGE_RULE.into()),
                                ("error_code", e.code.as_str().into()),
                            ]);
                            self.input_receipts.insert(
                                &q.command_id,
                                StoredInputReceipt { payload_hash: q.payload_hash, receipt },
                            );
                        }
                    }
                }
            }
        }

        // Step 4b2: Resolve active occurrences whose terminal request results were deferred awaiting the live world
        // frontier (spec 16.1 step 7, spec 19.1 step 4).
        // The housekeeping below (steps 4b2 to 5) looks at the instances in `attention` and at no other.
        let compiled = self.instances.compiled.clone();
        let mut attention: Vec<u32> = Vec::new();
        self.gather_attention(&mut attention, true);
        let mut pending_resolutions: Vec<(String, String, String, String)> = Vec::new();
        {
            let names = &self.instances.names;
            for at in &attention {
                let inst = self.instances.row(*at);
                if inst.status.is_terminal() {
                    continue;
                }
                for o in inst.occurrences.iter().filter(|o| o.status == OccurrenceStatus::Active) {
                    if let Some(req_id) = o.requests.last() {
                        if let Some(req) = self.outbox.by_id(req_id).filter(|r| r.status.is_terminal()) {
                            pending_resolutions.push((names.text(inst.id), o.id.text(), req.request_id.clone(), req.status.as_str().to_string()));
                        }
                    }
                }
            }
        }
        for (iid, oid, req_id, req_status) in pending_resolutions {
            self.resolve_occurrence_from_request_at(&iid, &oid, &req_id, &req_status, Some(world))?;
            self.touch_instance(&iid);
            self.revision += 1;
        }

        // Step 4c: the invalidation rules of the occurrences in the states their rules name (spec 8, 12: "Invalidated |
        // Required condition becomes impossible or invalidation rule succeeds"). Only a true condition invalidates.
        let tick = self.tick;
        let mut invalidated: Vec<(String, String, Vec<Value>)> = Vec::new();
        self.gather_attention(&mut attention, false);
        {
            let names = &self.instances.names;
            for at in &attention {
                let inst = self.instances.row(*at);
                if inst.status.is_terminal() {
                    continue;
                }
                let Some(graph) = compiled.graph(inst.graph_row) else { continue };
                for o in &inst.occurrences {
                    let Some(rule) = graph.node(o.node).and_then(|n| n.invalidation.as_ref()) else { continue };
                    if o.status.is_terminal() || !rule.states.contains(&o.status) {
                        continue;
                    }
                    let (value, leaves) = EvalCx { world, names, inst, bindings: &o.bindings, request_status: None }.run(&rule.when);
                    self.last_epoch_work.predicates_evaluated += leaves;
                    if value == TriBool::True {
                        // The record of an invalidation carries the condition as it was read: made by the tree
                        // evaluator, on the record, for this one occurrence.
                        let (iid, oid) = (names.text(inst.id), o.id.text());
                        let record = &self.instances[&iid];
                        let read = self.content.graphs.get(&record.graph_id).and_then(|g| g.nodes.get(&record.occurrences[&oid].node_id)).and_then(|n| n.invalidation.as_ref()).map(|r| evaluate_cond(&r.when, world, record, &record.occurrences[&oid].bindings, None));
                        let leaves = read.map_or_else(Vec::new, |ev| ev.leaves.iter().map(|l| Value::map([("predicate", l.predicate.as_str().into()), ("value", l.value.as_str().into())])).collect());
                        invalidated.push((iid, oid, leaves));
                    }
                }
            }
        }
        for (iid, oid, leaves) in invalidated {
            let (node_id, visibility, keys, requests) = {
                let occ = self.instances.get_mut(&iid).unwrap().occurrences.get_mut(&oid).unwrap();
                occ.transition(OccurrenceStatus::Invalidated)?;
                (occ.node_id.clone(), occ.visibility_policy.clone(), occ.exclusion_keys.clone(), occ.request_ids.clone())
            };
            self.end_occurrence_holdings(&oid, &keys, &requests, RequestStatus::CancelRequested);
            self.touch_instance(&iid);
            self.revision += 1;
            self.emit_event(JournalEventType::NodeInvalidated, &iid, Some(&node_id), Some(&oid), Value::map([("occurrence_id", oid.as_str().into()), ("condition", Value::List(leaves)), ("edge_id", Value::Null)]), vec![], &visibility);
        }

        // A deadline that counts from an event starts when the event is committed (spec 12.2): the first epoch that
        // has an event of the type at or after the occurrence's selection sets it, once.
        let mut event_deadlines: Vec<(String, String, Tick)> = Vec::new();
        self.gather_attention(&mut attention, false);
        {
            let names = &self.instances.names;
            for at in &attention {
                let inst = self.instances.row(*at);
                let Some(graph) = compiled.graph(inst.graph_row) else { continue };
                for o in inst.occurrences.iter().filter(|o| !o.status.is_terminal() && o.deadline_tick.is_none()) {
                    let Some((event_type, ticks)) = graph.node(o.node).and_then(|n| n.timeout_after_event) else { continue };
                    if let Some(&at_tick) = inst.event_last_tick.get(event_type).filter(|at_tick| **at_tick >= o.selected_tick) {
                        event_deadlines.push((names.text(inst.id), o.id.text(), at_tick + ticks));
                    }
                }
            }
        }
        for (iid, oid, deadline) in event_deadlines {
            let requests = {
                let occ = self.instances.get_mut(&iid).unwrap().occurrences.get_mut(&oid).unwrap();
                occ.deadline_tick = Some(deadline);
                occ.request_ids.clone()
            };
            for r in requests {
                if let Some(req) = self.outbox.get_mut(&r) {
                    req.deadline_tick = Some(deadline);
                }
            }
            self.revision += 1;
        }

        // Step 4d: Evaluate declarative obligation resolution conditions (spec 17) before deadlines.
        let mut auto_disposed: Vec<(String, String, String, ObligationStatus)> = Vec::new();
        self.gather_attention(&mut attention, false);
        {
            let names = &self.instances.names;
            for at in &attention {
                let inst = self.instances.row(*at);
                if inst.status.is_terminal() {
                    continue;
                }
                let Some(graph) = compiled.graph(inst.graph_row) else { continue };
                if graph.resolutions.is_empty() {
                    continue;
                }
                for ob in inst.obligations.iter().filter(|o| o.status == ObligationStatus::Open) {
                    for rc in graph.resolutions.get(ob.def).into_iter().flatten() {
                        let (value, leaves) = EvalCx { world, names, inst, bindings: &ob.relevant_bindings, request_status: None }.run(&rc.when);
                        self.last_epoch_work.predicates_evaluated += leaves;
                        if value == TriBool::True {
                            auto_disposed.push((names.text(inst.id), ob.id.text(), rc.disposition.to_string(), rc.status));
                            break;
                        }
                    }
                }
            }
        }
        for (iid, ob_id, disposition, st) in auto_disposed {
            if let Some(ob) = self.instances.get_mut(&iid).and_then(|i| i.obligations.get_mut(&ob_id)) {
                if ob.status == ObligationStatus::Open {
                    ob.status = st;
                    ob.disposition = Some(disposition.clone());
                    self.touch_instance(&iid);
                    self.revision += 1;
                    self.emit_event(
                        JournalEventType::ObligationDisposed,
                        &iid,
                        None,
                        None,
                        Value::map([("obligation_id", ob_id.as_str().into()), ("disposition", disposition.as_str().into())]),
                        vec![],
                        PUBLIC_POLICY,
                    );
                }
            }
        }

        // Step 5: obligation escalations (once per threshold, AT-28), obligation deadlines (once per obligation,
        // spec 17) and the timeouts of active occurrences.
        type Escalation = (String, String, i64, Option<String>, Option<String>);
        let mut due: Vec<(String, Vec<Escalation>, Vec<String>, Vec<String>)> = Vec::new();
        self.gather_attention(&mut attention, false);
        {
            let names = &self.instances.names;
            for at in &attention {
                let inst = self.instances.row(*at);
                let Some(graph) = compiled.graph(inst.graph_row) else { continue };
                let mut escalations: Vec<Escalation> = Vec::new();
                let mut past_deadline: Vec<String> = Vec::new();
                for ob in inst.obligations.iter().filter(|ob| ob.status == ObligationStatus::Open) {
                    if tick >= ob.deadline_tick && ob.deadline_expired_tick.is_none() {
                        past_deadline.push(ob.id.text());
                    }
                    for (i, (step, after_ticks)) in graph.escalations.get(ob.def).into_iter().flatten().enumerate() {
                        if tick - ob.created_tick >= *after_ticks && !ob.applied_escalations.contains(*step) {
                            // What the step does is read from its declaration, the once it falls due.
                            let declared = self.content.graphs.get(names.name(inst.graph)).and_then(|g| g.obligations.get(names.name(ob.def))).and_then(|d| d.escalation.get(i));
                            if let Some(step) = declared {
                                escalations.push((ob.id.text(), step.id.clone(), step.urgency_delta, step.target_node.clone(), step.activate_gate.clone()));
                            }
                        }
                    }
                }
                let expired: Vec<String> = inst.occurrences.iter().filter(|o| !o.status.is_terminal() && o.deadline_tick.map_or(false, |d| tick >= d)).map(|o| o.id.text()).collect();
                if !escalations.is_empty() || !expired.is_empty() || !past_deadline.is_empty() {
                    due.push((names.text(inst.id), escalations, past_deadline, expired));
                }
            }
        }
        for (iid, escalations, past_deadline, expired) in &due {
            self.touch_instance(iid);
            for (ob_id, step_id, delta, target_node, gate) in escalations {
                if let Some(inst) = self.instances.get_mut(iid) {
                    if let Some(ob) = inst.obligations.get_mut(ob_id) {
                        ob.applied_escalations.insert(step_id.clone());
                    }
                    if let Some(tn) = target_node {
                        *inst.urgency_adjustments.entry(tn.clone()).or_insert(0) += *delta;
                    }
                    if let Some(g) = gate {
                        inst.active_gates.insert(g.clone());
                    }
                }
                self.emit_event(JournalEventType::ObligationEscalated, iid, None, None, Value::map([("obligation_id", ob_id.as_str().into()), ("step", step_id.as_str().into())]), vec![], PUBLIC_POLICY);
            }
            // Spec 17: "An expired deadline shall trigger escalation or a declared disposition; it shall not
            // silently close an obligation." The steps due by now have just been applied. The deadline is recorded
            // with what it triggered, once (the record's `deadline_expired_tick` is the idempotency key); the
            // obligation takes the disposition its definition declares for the deadline, with the deadline as the
            // cause, or stays open until something disposes of it.
            for ob_id in past_deadline {
                let (declared, deadline_tick, steps) = {
                    let inst = self.instances.get_mut(iid).unwrap();
                    let declared = self.content.graphs[&inst.graph_id].deadline_dispositions.get(&inst.obligations[ob_id].definition_id).cloned();
                    let ob = inst.obligations.get_mut(ob_id).unwrap();
                    ob.deadline_expired_tick = Some(tick);
                    if let Some(d) = &declared {
                        ob.status = d.status;
                        ob.disposition = Some(d.disposition.clone());
                    }
                    (declared, ob.deadline_tick, Value::List(ob.applied_escalations.iter().map(|step| step.as_str().into()).collect()))
                };
                let disposition = declared.as_ref().map(|d| d.disposition.clone());
                let payload = Value::map([
                    ("obligation_id", ob_id.as_str().into()),
                    ("deadline_tick", deadline_tick.into()),
                    ("disposition", disposition.as_deref().map_or(Value::Null, Value::from)),
                    ("escalations", steps),
                ]);
                let deadline_event = self.emit_event(JournalEventType::ObligationDeadlineExpired, iid, None, None, payload, vec![], PUBLIC_POLICY);
                if let Some(disposition) = disposition {
                    let payload = Value::map([("obligation_id", ob_id.as_str().into()), ("disposition", disposition.as_str().into())]);
                    self.emit_event(JournalEventType::ObligationDisposed, iid, None, None, payload, vec![deadline_event], PUBLIC_POLICY);
                }
            }
            // Occurrence timeouts (spec 12, 12.2): the occurrence expires, with the outcome its node declares for the
            // deadline and that outcome's effects, or with none; what it held is released and its open requests
            // expire with it. A result that comes later is a late result (spec 16.2). An input committed at this
            // frontier came before (the default precedence: "committed input sequence before deadline processing").
            for oid in expired {
                let (node_id, bindings, deadline, keys, requests, visibility) = {
                    let occ = &self.instances[iid].occurrences[oid];
                    (occ.node_id.clone(), occ.bindings.clone(), occ.deadline_tick, occ.exclusion_keys.clone(), occ.request_ids.clone(), occ.visibility_policy.clone())
                };
                let graph_id = self.instances[iid].graph_id.clone();
                let node = &self.content.graphs[&graph_id].nodes[&node_id];
                let outcome = node.timeout_outcome.as_ref().and_then(|id| node.outcomes.iter().find(|o| o.id == *id)).map(|o| (o.id.clone(), o.effects.clone()));
                {
                    let inst = self.instances.get_mut(iid).unwrap();
                    let occ = inst.occurrences.get_mut(oid).unwrap();
                    occ.transition(OccurrenceStatus::Expired)?;
                    occ.outcome_id = outcome.as_ref().map(|(id, _)| id.clone());
                    let repeat_key = occ.repeat_key.clone();
                    if outcome.is_some() {
                        *inst.node_terminal_counts.entry(node_id.clone()).or_insert(0) += 1;
                        *inst.repeat_terminal_counts.entry(repeat_key).or_insert(0) += 1;
                    }
                }
                self.end_occurrence_holdings(oid, &keys, &requests, RequestStatus::Expired);
                if let Some((_, effects)) = &outcome {
                    self.apply_effects(iid, oid, &node_id, effects, &bindings)?;
                }
                self.revision += 1;
                let payload = Value::map([
                    ("occurrence_id", oid.as_str().into()),
                    ("deadline_tick", deadline.map_or(Value::Null, Value::from)),
                    ("outcome", outcome.as_ref().map_or(Value::Null, |(id, _)| id.as_str().into())),
                ]);
                let expired_event = self.emit_event(JournalEventType::NodeExpired, iid, Some(&node_id), Some(oid), payload, vec![], &visibility);
                if outcome.is_some() {
                    self.process_effect_edges(iid, oid, &expired_event)?;
                }
            }
        }

        self.refile_attention(&attention);

        // Step 6-8: Candidate evaluation, deterministic ranking, arbitration, selection & activation.
        let mut selected_count = 0usize;
        let mut requests_created = 0usize;
        let mut work_limit_reached = activations_pending;
        // A selection could not read back from the world's journal an event it would leave next in a run: the epoch
        // selects nothing more (spec 20).
        let mut history_gap = false;
        // Whether something a candidate depends on has changed since the candidates were last evaluated: true until
        // the first round evaluates, and again after every selection.
        let mut stale = true;
        // AT-34: the semantic states each instance's zero-time chain has passed through in this epoch, and how many
        // occurrences it had when last looked at.
        let mut chain_states: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        // The occurrences the rounds make have numbers from here on: how many an instance had before them is how
        // many of its occurrences have a lower one.
        let id_floor = self.next_id;
        let mut looked: nexus::KeyMap<u32, usize> = Default::default();

        for _round in 0..self.cfg.max_zero_time_cycles {
            if selected_count >= max_sel || history_gap {
                break;
            }
            // Spec 19.2: "Detect repeated equivalent semantic states in a zero-time reaction chain. Suspend the
            // offending chain and record a cycle diagnostic." An instance the last round selected in is looked at;
            // one whose semantic state is one it was in earlier in this epoch, at this tick, is suspended. A changed
            // repeat key or a new trigger is a different state; a later tick is a later epoch. Only an instance
            // whose row has been written since the last round can have another occurrence.
            self.instances.sync();
            let written = self.instances.take_changed(crate::table::HOUSEKEEPING);
            let mut moved: Vec<(u32, usize)> = written
                .iter()
                .filter_map(|at| {
                    let x = self.instances.row(*at);
                    let before = looked.get(at).copied().unwrap_or_else(|| x.occurrences.iter().filter(|o| o.number < id_floor).count());
                    (x.status == InstanceStatus::Running && before != x.occurrences.len()).then(|| (*at, x.occurrences.len()))
                })
                .collect();
            self.attention.carry.extend(written);
            {
                let table = &self.instances;
                moved.sort_by(|a, b| table.id_text(a.0).cmp(table.id_text(b.0)));
            }
            for (at, n) in moved {
                looked.insert(at, n);
                let iid = self.instances.id_text(at).to_string();
                let state = json::hash(&self.instances[&iid].semantic_state());
                if !chain_states.entry(iid.clone()).or_default().insert(state) {
                    self.instances.get_mut(&iid).unwrap().status = InstanceStatus::Suspended;
                    self.revision += 1;
                    self.emit_event(JournalEventType::CycleDetected, &iid, None, None, Value::map([("reason", "ZERO_TIME_CYCLE".into())]), vec![], PUBLIC_POLICY);
                }
            }

            // Spec 15.2 step 1: "Enumerate dirty candidates and retain still-valid candidates from the current
            // frontier." With the index, the round evaluates the candidates that are stale and those that depend on
            // the world or the clock; without, every node of every running instance. A node that is not evaluated
            // keeps the reason it was last left unselected for.
            self.instances.sync();
            let plan = self.event_index.take_plan(&self.instances, indexed, world);
            stale = false;
            // Which candidates have begun or stopped waiting (spec 15.1 age_adjustment), applied after the round's
            // evaluation: `(instance row, node, still a candidate)`.
            let mut waiting: Vec<(u32, Label, bool)> = Vec::new();
            let mut candidates: Vec<Candidate> = Vec::new();
            let compiled = self.instances.compiled.clone();
            for (at, stale_nodes) in &plan {
                let at = *at;
                // The instance as the round finds it: what the evaluation of each of its nodes reads.
                let inst = self.instances.shared(at);
                let Some(graph) = compiled.graph(inst.graph_row) else { continue };
                let every_node: Vec<u16>;
                let node_rows: &[u16] = match stale_nodes {
                    Some(rows) => rows,
                    None => {
                        every_node = (0..graph.nodes.len() as u16).collect();
                        &every_node
                    }
                };
                for node_row in node_rows.iter().copied() {
                    let node = &graph.nodes[node_row as usize];
                    self.last_epoch_work.nodes_evaluated += 1;
                    // The verdict on the node; for a candidate, the constraint on the whole domain that refuses it and
                    // the informational constraints that hold for it; for a node left, the hard constraints that hold.
                    let asked = self.decision_point.is_some();
                    let leaves_before = self.last_epoch_work.predicates_evaluated;
                    let (verdict, refusal, noted, conflicts) = {
                        // A dynamic role is a choice: put to the decision point when the domain has one, else taken
                        // in fixed order (spec 11; rule 3; D5).
                        let point = self.decision_point.as_mut().map(|p| &mut **p as &mut dyn DecisionPoint);
                        let (rows, names) = self.instances.split();
                        let sched = Sched { cfg: &self.cfg, tick: self.tick, reservations: &self.reservations, rows, world };
                        let verdict = sched.evaluate_node(names, point, graph, &inst, node, &mut self.last_epoch_work.predicates_evaluated);
                        let (mut refusal, mut noted, mut conflicts) = (None, Vec::new(), Vec::new());
                        match &verdict {
                            Verdict::Candidate { bindings, .. } => {
                                refusal = compiled
                                    .domain_constraints
                                    .iter()
                                    .map(|(g, c)| &compiled.graphs[*g as usize].constraints[*c as usize])
                                    .find(|c| c.is_active_at(self.tick) && c.applies_to(Some(node.label), Some(node.arc)) && sched.holds(names, &c.condition, &inst, bindings))
                                    .map(|c| c.reason_code.clone());
                                if refusal.is_none() {
                                    noted = node
                                        .constraints
                                        .iter()
                                        .copied()
                                        .filter(|c_at| {
                                            let c = &graph.constraints[*c_at as usize];
                                            c.severity == crate::schema::ConstraintSeverity::Informational
                                                && c.phase == crate::schema::ConstraintPhase::Candidate
                                                && c.is_active_at(self.tick)
                                                && sched.holds(names, &c.condition, &inst, bindings)
                                        })
                                        .collect();
                                }
                            }
                            Verdict::Left(reason) if !reason.is(EXCLUSION_RESERVED) => conflicts = sched.held_conflicts(names, graph, &inst, node),
                            Verdict::Left(_) => {}
                        }
                        (verdict, refusal, noted, conflicts)
                    };
                    if cfg!(debug_assertions) && !asked {
                        self.check_verdict(world, &inst, node.label, &verdict, self.last_epoch_work.predicates_evaluated - leaves_before);
                    }
                    match verdict {
                        Verdict::Candidate { terms, bindings, roles, keys } => {
                            if let Some(reason) = refusal {
                                self.event_index.set_reason(at, node_row, Reason::Text(reason));
                                waiting.push((at, node.label, false));
                                continue;
                            }
                            for c_at in noted {
                                let c = &graph.constraints[c_at as usize];
                                let (iid, nid) = self.candidate_ids(at, node_row);
                                let payload = Value::map([
                                    ("constraint_id", self.instances.names.name(c.label).into()),
                                    ("phase", "candidate".into()),
                                    ("scope", c.scope.as_str().into()),
                                    ("reason_code", c.reason_code.as_str().into()),
                                    ("target", nid.as_str().into()),
                                ]);
                                self.emit_event(JournalEventType::ConstraintDiagnostic, &iid, Some(&nid), None, payload, vec![], PUBLIC_POLICY);
                            }
                            self.event_index.clear_reason(at, node_row);
                            candidates.push(Candidate { score: terms.score(), at, node: node_row, bindings, keys, roles, terms });
                            waiting.push((at, node.label, true));
                        }
                        // Another occurrence holds the key: the node is eligible, and is looked at again whenever
                        // a round is, since nothing in its own instance changes when the key is released.
                        Verdict::Left(reason) if reason.is(EXCLUSION_RESERVED) => {
                            self.event_index.leave_eligible(at, node_row, reason);
                            waiting.push((at, node.label, true));
                        }
                        Verdict::Left(reason) => {
                            if conflicts.len() >= 2 {
                                let (iid, nid) = self.candidate_ids(at, node_row);
                                let held: Vec<(String, String)> = conflicts
                                    .iter()
                                    .map(|c_at| {
                                        let c = &graph.constraints[*c_at as usize];
                                        (self.instances.names.text(c.label), c.reason_code.to_string())
                                    })
                                    .collect();
                                self.constraint_conflict(&iid, &nid, &held, world);
                            }
                            self.event_index.set_reason(at, node_row, reason);
                            waiting.push((at, node.label, false));
                        }
                    }
                }
            }

            self.note_waiting(waiting);
            if candidates.is_empty() {
                break;
            }
            // Deterministic sort: descending score, then instance_id, node_id (spec 15.2, AT-13). The nodes of a
            // graph are numbered in the order of their ids.
            {
                let table = &self.instances;
                candidates.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| table.id_text(a.at).cmp(table.id_text(b.at))).then(a.node.cmp(&b.node)));
            }
            let total_cands = candidates.len();
            let ranking: Vec<RankedCandidate> = candidates
                .iter()
                .map(|c| {
                    let (instance_id, node_id) = self.candidate_ids(c.at, c.node);
                    RankedCandidate { instance_id, node_id, score: c.score, terms: c.terms }
                })
                .collect();
            // What the round left unselected before it selected, for the trace of each selection it makes.
            let left_before = DeferredReasons(Reasons::Listed(self.unselected()));

            let mut selected_any_this_round = false;
            let mut ranked = candidates.into_iter();
            while let Some(cand) = ranked.next() {
                // A selection earlier in the round wrote its instance's record: the rows say so before they are read.
                self.instances.sync();
                let (c_at, c_node, score) = (cand.at, cand.node, cand.score);
                let (iid, nid) = self.candidate_ids(c_at, c_node);
                let bindings = crate::table::bound_to(&cand.bindings, &self.instances.names);
                let (excl_keys, roles) = (cand.keys, cand.roles);
                if selected_count >= max_sel {
                    // Spec 19.2: "When a limit is reached, return `WORK_LIMIT_REACHED` and preserve pending work."
                    // This candidate and those ranked after it stay eligible for the next epoch.
                    work_limit_reached = true;
                    self.leave(c_at, c_node, Reason::Code(WORK_LIMIT_REACHED));
                    for rest in ranked.by_ref() {
                        self.leave(rest.at, rest.node, Reason::Code(WORK_LIMIT_REACHED));
                    }
                    break;
                }
                if excl_keys.iter().any(|k| self.reservations.contains_key(k)) {
                    // A candidate ranked above it took the key in this round (spec 15.2 step 6).
                    self.leave(c_at, c_node, Reason::Code(EXCLUSION_RESERVED));
                    continue;
                }
                // Spec 28: "Define configurable limits for ... active occurrences ... requests per epoch ... Return a
                // diagnostic and a continuation token when a runtime limit is reached."
                if self.cfg.limits.max_active_occurrences > 0 && self.active_occurrences() >= self.cfg.limits.max_active_occurrences {
                    work_limit_reached = true;
                    self.revision += 1;
                    let domain_id = self.cfg.domain_id.clone();
                    let count = self.active_occurrences() as i64;
                    let maximum = self.cfg.limits.max_active_occurrences as i64;
                    self.emit_event(
                        JournalEventType::LimitReached,
                        &domain_id,
                        None,
                        None,
                        Value::map([("limit", "max_active_occurrences".into()), ("count", count.into()), ("maximum", maximum.into())]),
                        vec![],
                        PUBLIC_POLICY,
                    );
                    self.leave(c_at, c_node, Reason::Code(WORK_LIMIT_REACHED));
                    for rest in ranked.by_ref() {
                        self.leave(rest.at, rest.node, Reason::Code(WORK_LIMIT_REACHED));
                    }
                    break;
                }
                let node_reqs = self
                    .content
                    .graphs
                    .get(&self.instances[&iid].graph_id)
                    .and_then(|g| g.nodes.get(&nid))
                    .map_or(0, |n| {
                        n.start_effects
                            .iter()
                            .filter(|e| matches!(e, NarrativeEffect::RequestWorldAction { .. } | NarrativeEffect::RequestHostTask { .. } | NarrativeEffect::RequestDisclosure { .. } | NarrativeEffect::RequestDisclosureDetailed { .. }))
                            .count()
                    });
                if self.cfg.limits.max_requests_per_epoch > 0 && node_reqs > 0 && requests_created + node_reqs > self.cfg.limits.max_requests_per_epoch {
                    work_limit_reached = true;
                    self.revision += 1;
                    let domain_id = self.cfg.domain_id.clone();
                    let maximum = self.cfg.limits.max_requests_per_epoch as i64;
                    self.emit_event(
                        JournalEventType::LimitReached,
                        &domain_id,
                        None,
                        None,
                        Value::map([("limit", "max_requests_per_epoch".into()), ("count", ((requests_created + node_reqs) as i64).into()), ("maximum", maximum.into())]),
                        vec![],
                        PUBLIC_POLICY,
                    );
                    self.leave(c_at, c_node, Reason::Code(WORK_LIMIT_REACHED));
                    for rest in ranked.by_ref() {
                        self.leave(rest.at, rest.node, Reason::Code(WORK_LIMIT_REACHED));
                    }
                    break;
                }
                // A narrative budget it counts against has too little left in its period (spec 15.2 step 6): it
                // stays eligible and waits for the budget.
                let graph_of = self.instances[&iid].graph_id.clone();
                if let Some(why) = self.budget_refusal(&iid, &self.content.graphs[&graph_of].nodes[&nid]) {
                    self.leave(c_at, c_node, Reason::from(why));
                    continue;
                }
                // The historical events this selection answers (spec 9.3, AT-07), and, for one that is the next of a
                // run left in the world's journal, the event after it, read back now, before anything is changed: a
                // journal that no longer holds it stops the epoch here with the candidate still eligible (spec 20: "A
                // gap in the event stream shall stop progression until the adapter restores the missing inputs").
                let consumption = crate::logic::events_to_consume(&self.content.graphs[&graph_of].nodes[&nid].eligibility, &self.instances[&iid], &bindings);
                let mut page_ins: Vec<(String, Option<crate::state::MatchedEvent>)> = Vec::new();
                let mut gap = None;
                for (_, event_id) in &consumption {
                    let Some(run) = EventIndex::run_of(self.instances.row(c_at), event_id) else { continue };
                    let kind = self.instances.row(c_at).paged[run].key.to_string();
                    if page_ins.iter().any(|(k, _)| *k == kind) {
                        continue;
                    }
                    let following = {
                        let (rows, names) = self.instances.split();
                        EventIndex::following(&compiled, &mut self.schemas, names, rows.row(c_at), run, world).map(|next| next.map(|m| m.to_text(names)))
                    };
                    match following {
                        Ok(next) => page_ins.push((kind, next)),
                        Err(e) if e.code == ErrorCode::HistoryGap => {
                            gap = Some(e.message);
                            break;
                        }
                        Err(e) => return Err(e),
                    }
                }
                if let Some(why) = gap {
                    history_gap = true;
                    self.leave(c_at, c_node, Reason::from(format!("HISTORY_GAP: {why}")));
                    for rest in ranked.by_ref() {
                        self.leave(rest.at, rest.node, Reason::Code("HISTORY_GAP"));
                    }
                    break;
                }
                self.touch_instance(&iid);
                let occ_id = self.alloc_id("occurrence");
                let graph_id = self.instances[&iid].graph_id.clone();
                let node = self.content.graphs[&graph_id].nodes[&nid].clone();
                let budgets = self.charge_budgets(&iid, &node);
                // A deadline counted from an event is set when the event is committed (step 5).
                let deadline = node.timeout_ticks.filter(|_| node.timeout_after_event.is_none()).map(|dt| self.tick + dt);
                let occ = Occurrence {
                    occurrence_id: occ_id.clone(),
                    instance_id: iid.clone(),
                    node_id: nid.clone(),
                    status: OccurrenceStatus::Selected,
                    bindings: bindings.clone(),
                    selected_tick: self.tick,
                    deadline_tick: deadline,
                    outcome_id: None,
                    exclusion_keys: excl_keys.clone(),
                    request_ids: Vec::new(),
                    suspension_tokens: BTreeSet::new(),
                    visibility_policy: node.visibility_policy.clone(),
                    repeat_key: node.repeat.scope.key(&node.id, Some(&bindings)).expect("bindings are known at selection"),
                };
                for k in &excl_keys {
                    self.reservations.reserve(k, &occ_id);
                }
                // A role bound for the first time asks the world to hold whoever fills it, if the role says so. A role
                // whose binding no longer held and that the scheduler bound again (its replacement policy allows it)
                // moves its hold, and the replacement is recorded with its cause in the role's declared binding scope
                // (spec 11).
                let node_arc = node.arc_id.clone();
                let changed: Vec<(String, BindingScope, Vec<String>, Vec<String>)> = bindings
                    .iter()
                    .filter_map(|(r, e)| {
                        let scope = self.content.graphs[&graph_id].roles.get(r).map_or(BindingScope::Instance, |d| d.binding_scope);
                        let old = match scope {
                            BindingScope::Instance => self.instances[&iid].bindings.get(r).map(|b| b.entities.clone()).unwrap_or_default(),
                            BindingScope::Arc => self.instances[&iid].arc_bindings.get(&node_arc).and_then(|m| m.get(r)).map(|b| b.entities.clone()).unwrap_or_default(),
                            BindingScope::Occurrence => Vec::new(),
                        };
                        (old != *e || scope == BindingScope::Occurrence).then(|| (r.clone(), scope, old, e.clone()))
                    })
                    .collect();
                // Spec 11: Do not automatically substitute a role that has an in-flight dispatched request.
                if let Some((r, _, _, _)) = changed.iter().find(|(r, scope, old, _)| {
                    *scope != BindingScope::Occurrence
                        && !old.is_empty()
                        && self.in_flight_dispatched_request_for_role(&iid, r, (*scope == BindingScope::Arc).then_some(node_arc.as_str())).is_some()
                }) {
                    for k in &excl_keys {
                        self.reservations.release(k, &occ_id);
                    }
                    self.leave(c_at, c_node, Reason::from(format!("BINDING_UNAVAILABLE: role {r} has an in-flight dispatched request")));
                    continue;
                }
                for (r, scope, old, ents) in &changed {
                    if *scope != BindingScope::Occurrence {
                        for e in old.iter().filter(|e| !ents.contains(e)) {
                            self.release_hold(&iid, r, e);
                        }
                    }
                    if let Some(h) = self.content.graphs[&self.instances[&iid].graph_id].roles.get(r).and_then(|d| d.hold.clone()) {
                        for e in ents {
                            self.place_hold(&iid, r, e, &h);
                        }
                    }
                }
                let mut replaced_records: Vec<(String, Option<String>, Vec<String>, Vec<String>)> = Vec::new();
                {
                    let tick = self.tick;
                    let inst = self.instances.get_mut(&iid).unwrap();
                    for (r, scope, old, ents) in changed {
                        match scope {
                            BindingScope::Instance => {
                                let rec = inst.bindings.entry(r.clone()).or_insert_with(|| BindingRecord { role_id: r.clone(), entities: Vec::new(), replacement_history: Vec::new() });
                                if !old.is_empty() {
                                    rec.replacement_history.push((old.clone(), ents.clone(), REBOUND_UNAVAILABLE.into(), tick));
                                    replaced_records.push((r.clone(), None, old, ents.clone()));
                                }
                                rec.entities = ents;
                            }
                            BindingScope::Arc => {
                                let rec = inst
                                    .arc_bindings
                                    .entry(node_arc.clone())
                                    .or_default()
                                    .entry(r.clone())
                                    .or_insert_with(|| BindingRecord { role_id: r.clone(), entities: Vec::new(), replacement_history: Vec::new() });
                                if !old.is_empty() {
                                    rec.replacement_history.push((old.clone(), ents.clone(), REBOUND_UNAVAILABLE.into(), tick));
                                    replaced_records.push((r.clone(), Some(node_arc.clone()), old, ents.clone()));
                                }
                                rec.entities = ents;
                            }
                            BindingScope::Occurrence => {}
                        }
                    }
                    *inst.node_selected_counts.entry(nid.clone()).or_insert(0) += 1;
                    inst.node_last_tick.insert(nid.clone(), self.tick);
                    inst.eligible_since.remove(&nid);
                    // What it counts against (spec 12.1): the node, or the node and whoever fills the key roles.
                    *inst.repeat_selected_counts.entry(occ.repeat_key.clone()).or_insert(0) += 1;
                    inst.repeat_last_tick.insert(occ.repeat_key.clone(), self.tick);
                    inst.occurrences.insert(occ_id.clone(), occ);
                }
                self.event_index.cooldown(c_at, c_node, self.tick, node.repeat.cooldown_ticks);
                for (rid, arc_id, old_ents, new_ents) in replaced_records {
                    let vis = self.role_event_visibility(&iid, &rid);
                    self.emit_event(
                        JournalEventType::BindingReplaced,
                        &iid,
                        Some(&nid),
                        Some(&occ_id),
                        Value::map([
                            ("role_id", rid.as_str().into()),
                            ("arc_id", arc_id.as_deref().map_or(Value::Null, Value::from)),
                            ("old_entities", Value::List(old_ents.iter().map(|e| e.as_str().into()).collect())),
                            ("new_entities", Value::List(new_ents.iter().map(|e| e.as_str().into()).collect())),
                            ("cause", REBOUND_UNAVAILABLE.into()),
                            ("issuer_id", "".into()),
                        ]),
                        vec![],
                        &vis,
                    );
                }
                self.selection_traces.insert(
                    occ_id.clone(),
                    SelectionExplanation {
                        occurrence_id: occ_id.clone(),
                        node_id: nid.clone(),
                        score,
                        alternatives_evaluated: total_cands,
                        ranking: ranking.clone(),
                        reserved: excl_keys.clone(),
                        budget_used: selected_count,
                        deferred_reasons: left_before.clone(),
                        roles,
                        budgets,
                    },
                );
                // The historical events this selection answers are consumed in their scopes and are its causes
                // (spec 9.3, AT-07).
                let consumed = {
                    let inst = self.instances.get_mut(&iid).unwrap();
                    for (kind, next) in page_ins {
                        take_paged_text(inst, &kind, next);
                    }
                    let consumed = consumption;
                    for (scope, event_id) in &consumed {
                        inst.consumed_events.entry(scope.clone()).or_default().insert(event_id.clone());
                    }
                    consumed.into_iter().map(|(_, e)| e).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>()
                };
                self.emit_event(JournalEventType::NodeSelected, &iid, Some(&nid), Some(&occ_id), Value::map([("score", score.into())]), consumed, &node.visibility_policy);

                // Activate occurrence & apply start effects
                self.instances.get_mut(&iid).unwrap().occurrences.get_mut(&occ_id).unwrap().transition(OccurrenceStatus::Active)?;
                let created_reqs = self.apply_effects(&iid, &occ_id, &nid, &node.start_effects, &bindings)?;
                requests_created += created_reqs;
                self.compact_traces();

                // Open any obligations configured with `open_on == nid`
                let content = self.content.clone();
                let definition = &content.graphs[&graph_id];
                let graph = compiled.graph(self.instances.graph_row_of(c_at)).unwrap();
                for &key in &graph.nodes[c_node as usize].opens {
                    let odef = &definition.obligations[self.instances.names.name(key)];
                    let ob_id = self.alloc_id("obligation");
                    let ob = ObligationRecord {
                        obligation_id: ob_id.clone(),
                        definition_id: odef.id.clone(),
                        instance_id: iid.clone(),
                        opening_occurrence_id: occ_id.clone(),
                        opening_event_id: None,
                        relevant_bindings: bindings.clone(),
                        status: ObligationStatus::Open,
                        disposition: None,
                        created_tick: self.tick,
                        deadline_tick: self.tick + odef.deadline_ticks,
                        deadline_expired_tick: None,
                        closure_required: odef.closure_required,
                        applied_escalations: BTreeSet::new(),
                        priority: self.content.graphs[&graph_id].obligation_priorities.get(&odef.id).copied().unwrap_or(0),
                    };
                    self.instances.get_mut(&iid).unwrap().obligations.insert(ob_id.clone(), ob);
                    let ev_id = self.emit_event(JournalEventType::ObligationOpened, &iid, Some(&nid), Some(&occ_id), Value::map([("obligation_id", ob_id.as_str().into())]), vec![], PUBLIC_POLICY);
                    if let Some(o) = self.instances.get_mut(&iid).and_then(|i| i.obligations.get_mut(&ob_id)) {
                        o.opening_event_id = Some(ev_id);
                    }
                }

                // If node has no pending external requests (e.g. Observe or Narrative), evaluate immediate outcomes
                if created_reqs == 0 {
                    self.evaluate_immediate_outcomes(&iid, &occ_id, &nid, &node, world, &bindings)?;
                }

                self.revision += 1;
                selected_count += 1;
                selected_any_this_round = true;
                stale = true;
            }
            if !selected_any_this_round || history_gap {
                break;
            }
        }

        self.compact_traces();
        // Spec 15.2 step 8: "Record deferred candidates and the exact reason for deferral." The rounds stopped on
        // a limit (the budget, the depth of a zero-time chain) with candidates not evaluated since the last
        // selection: they are evaluated now, at this frontier, and none is selected. One that could have been is
        // left for the limit and stays eligible (spec 19.2: "When a limit is reached, return `WORK_LIMIT_REACHED`
        // and preserve pending work"). No choice is put to the host for a role of a candidate this epoch cannot
        // select: the fixed-order binding answers whether there is one.
        if stale && !history_gap {
            self.instances.sync();
            let mut waiting: Vec<(u32, Label, bool)> = Vec::new();
            let compiled = self.instances.compiled.clone();
            for (at, stale_nodes) in self.event_index.take_plan(&self.instances, indexed, world) {
                let inst = self.instances.shared(at);
                let Some(graph) = compiled.graph(inst.graph_row) else { continue };
                let node_rows: Vec<u16> = stale_nodes.unwrap_or_else(|| (0..graph.nodes.len() as u16).collect());
                for node_row in node_rows {
                    let node = &graph.nodes[node_row as usize];
                    self.last_epoch_work.nodes_evaluated += 1;
                    let leaves_before = self.last_epoch_work.predicates_evaluated;
                    let verdict = {
                        let (rows, names) = self.instances.split();
                        let sched = Sched { cfg: &self.cfg, tick: self.tick, reservations: &self.reservations, rows, world };
                        sched.evaluate_node(names, None, graph, &inst, node, &mut self.last_epoch_work.predicates_evaluated)
                    };
                    if cfg!(debug_assertions) {
                        self.check_verdict(world, &inst, node.label, &verdict, self.last_epoch_work.predicates_evaluated - leaves_before);
                    }
                    match verdict {
                        Verdict::Candidate { .. } => {
                            let (iid, nid) = self.candidate_ids(at, node_row);
                            let refusal = self.content.graphs.get(self.instances.names.name(inst.graph)).and_then(|g| g.nodes.get(&nid)).and_then(|def| self.budget_refusal(&iid, def));
                            match refusal {
                                Some(why) => self.leave(at, node_row, Reason::from(why)),
                                None => {
                                    work_limit_reached = true;
                                    self.leave(at, node_row, Reason::Code(WORK_LIMIT_REACHED));
                                }
                            }
                            waiting.push((at, node.label, true));
                        }
                        Verdict::Left(reason) if reason.is(EXCLUSION_RESERVED) => {
                            self.leave(at, node_row, reason);
                            waiting.push((at, node.label, true));
                        }
                        Verdict::Left(reason) => {
                            self.event_index.set_reason(at, node_row, reason);
                            waiting.push((at, node.label, false));
                        }
                    }
                }
            }
            self.note_waiting(waiting);
        }
        // Step 9: Evaluate graph completion conditions (AT-27, AT-29: required open obligations block completion).
        // With the index, of the instances something happened to and of those whose completion the world or the
        // clock decides; without, of every running instance.
        self.instances.sync();
        for at in self.event_index.take_completions(&self.instances, indexed) {
            self.instances.sync();
            let Some(graph) = compiled.graph(self.instances.row(at).graph_row) else { continue };
            // Milestone fallbacks can write gates, terminal outcomes and obligations.
            // Evaluate completion once, after those writes, on the resulting row.
            if graph.has_groups {
                let iid = self.instances.id_text(at).to_string();
                self.evaluate_milestones(&iid, world)?;
                self.instances.sync();
            }
            let inst = self.instances.row(at);
            if inst.status != InstanceStatus::Running { continue; }
            let none = Bound::new();
            let cx = EvalCx { world, names: &self.instances.names, inst, bindings: &none, request_status: None };
            let blocked = graph.completion_constraints.iter().map(|c| &graph.constraints[*c as usize]).any(|c| c.is_active_at(self.tick) && cx.run(&c.condition).0 == TriBool::True);
            if blocked || inst.obligations.iter().any(|o| o.closure_required && !o.status.is_terminal())
                || inst.occurrences.is_empty() || cx.run(&graph.completion).0 != TriBool::True {
                if cfg!(debug_assertions) && !graph.has_groups { self.check_unresolved(self.instances.id_text(at), world); }
                continue;
            }
            let iid = self.instances.id_text(at).to_string();
            let resolves = !graph.has_groups || {
                let record = &self.instances[&iid];
                let def = &self.content.graphs[&record.graph_id];
                def.outcome_groups.iter().all(|grp| self.group_satisfied(def, record, grp))
            };
            if resolves {
                let graph_id = self.instances.names.text(inst.graph);
                self.instances.set_status(at, InstanceStatus::Resolved);
                self.revision += 1;
                self.drop_from_index(&iid);
                // The story no longer needs them: give the world's holds back.
                let held: Vec<(String, String)> = self.holds.values().filter(|(i, _, _)| *i == iid).map(|(_, r, e)| (r.clone(), e.clone())).collect();
                for (r, e) in held {
                    self.release_hold(&iid, &r, &e);
                }
                self.emit_event(JournalEventType::GraphResolved, &iid, None, None, Value::map([("graph_id", graph_id.as_str().into())]), vec![], PUBLIC_POLICY);
            }
        }

        // What the epoch left unselected, of the instances still running after it.
        self.instances.sync();
        let deferred = self.unselected();
        // Work the limit left keeps a continuation token, deterministic from the frontier and the narrative revision.
        self.continuation = work_limit_reached.then(|| Continuation {
            token: format!("continuation:{}:{}:{}:{}", world.tick(), world.revision(), world.cursor(), self.revision),
            tick: world.tick(),
            world_revision: world.revision(),
            world_cursor: world.cursor(),
            world_provider_revision: world.provider_revision(),
        });
        Ok(EpochResult {
            tick: self.tick,
            revision: self.revision,
            events_processed,
            occurrences_selected: selected_count,
            requests_created,
            work_limit_reached,
            history_gap,
            deferred,
            continuation: self.continuation().map(str::to_string),
            merge_rule: INPUT_MERGE_RULE.into(),
            merged_gateway_sequences,
        })
    }

    /// How many occurrences have ended with one of an outcome group's member outcomes, by the group's resolution
    /// scope (spec 7.1): the instance's own (`None`), the instance's in each arc a member node belongs to (`Some(arc)`),
    /// or those of every instance of the graph (`None`).
    fn group_counts(&self, graph: &GraphDef, inst: &GraphInstance, grp: &crate::schema::OutcomeGroupDef) -> Vec<(Option<String>, usize)> {
        use crate::schema::ResolutionScope;
        let member = |o: &Occurrence| o.outcome_id.as_ref().map_or(false, |oid| grp.member_outcomes.iter().any(|(mn, mo)| *mn == o.node_id && mo == oid));
        match grp.resolution_scope {
            ResolutionScope::Instance => vec![(None, inst.occurrences.values().filter(|o| member(o)).count())],
            ResolutionScope::Graph => vec![(None, self.instances.values().filter(|i| i.graph_id == inst.graph_id).flat_map(|i| i.occurrences.values()).filter(|o| member(o)).count())],
            ResolutionScope::Arc => {
                let arcs: BTreeSet<&str> = grp.member_outcomes.iter().filter_map(|(n, _)| graph.nodes.get(n).map(|nd| nd.arc_id.as_str())).collect();
                arcs.into_iter()
                    .map(|arc| (Some(arc.to_string()), inst.occurrences.values().filter(|o| member(o) && graph.nodes.get(&o.node_id).map_or(false, |n| n.arc_id == arc)).count()))
                    .collect()
            }
        }
    }

    /// Whether an outcome group's counts are all within its minimum and maximum: what the graph needs of it to reach
    /// `resolved` (spec 7.1).
    fn group_satisfied(&self, graph: &GraphDef, inst: &GraphInstance, grp: &crate::schema::OutcomeGroupDef) -> bool {
        self.group_counts(graph, inst, grp).iter().all(|(_, n)| *n >= grp.min_count && *n <= grp.max_count)
    }

    /// Whether some member of a group can still end with an outcome of the group (in `arc`, for an arc scope): a
    /// member node has an occurrence in flight, or its repeat policy allows another one (a limit counted per binding
    /// always may, for a new entity). What cannot be known, the world's conditions, is not counted against it: a
    /// member that is only waiting for its conditions is a permitted resolution still available.
    fn group_can_still_resolve(graph: &GraphDef, inst: &GraphInstance, grp: &crate::schema::OutcomeGroupDef, arc: Option<&str>) -> bool {
        use crate::schema::ResolutionScope;
        if grp.resolution_scope == ResolutionScope::Graph {
            // Another instance of the graph can always be started.
            return true;
        }
        grp.member_outcomes.iter().filter(|(nid, _)| arc.map_or(true, |a| graph.nodes.get(nid).map_or(false, |n| n.arc_id == a))).any(|(nid, _)| {
            let Some(node) = graph.nodes.get(nid) else { return false };
            if inst.occurrences.values().any(|o| o.node_id == *nid && !o.status.is_terminal()) {
                return true;
            }
            match &node.repeat.scope {
                RepeatScope::Binding { .. } => true,
                RepeatScope::Instance => {
                    let counts = if node.repeat.count_on_select { &inst.repeat_selected_counts } else { &inst.repeat_terminal_counts };
                    counts.get(nid).copied().unwrap_or(0) < node.repeat.max_count
                }
            }
        })
    }

    /// Spec 13: "A required milestone shall define acceptable resolutions, a deadline or evaluation boundary, and a
    /// fallback policy. If no permitted resolution is available, record `MILESTONE_BLOCKED`. Do not manufacture a world
    /// event." An outcome group is the milestone: its members are the acceptable resolutions, each epoch's look at a
    /// running instance is the evaluation boundary. A group is blocked, once, when it has more outcomes than its
    /// maximum (they cannot be taken back) or fewer than its minimum and no member can still end with one. The block is
    /// recorded in the journal and the instance, then the group's fallback applies: nothing more, a gate set so
    /// authored fallback nodes can take over, or the instance failed.
    fn evaluate_milestones(&mut self, iid: &str, world: &dyn WorldView) -> Result<()> {
        let blocked: Vec<(crate::schema::OutcomeGroupDef, Option<String>, usize)> = {
            let inst = &self.instances[iid];
            let Some(graph) = self.content.graphs.get(&inst.graph_id) else { return Ok(()) };
            let mut blocked = Vec::new();
            for grp in graph.outcome_groups.iter().filter(|g| !inst.blocked_milestones.contains(&g.id)) {
                let violation = self.group_counts(graph, inst, grp).into_iter().find(|(arc, n)| *n > grp.max_count || (*n < grp.min_count && !Self::group_can_still_resolve(graph, inst, grp, arc.as_deref())));
                if let Some((arc, n)) = violation {
                    blocked.push((grp.clone(), arc, n));
                } else if let Some(deadline) = grp.deadline_ticks {
                    let deadline_reached = self.tick >= inst.created_tick.saturating_add(deadline);
                    let count_below_min = self.group_counts(graph, inst, grp).iter().all(|(_, n)| *n < grp.min_count);
                    if deadline_reached && count_below_min {
                        blocked.push((grp.clone(), None, 0));
                    }
                }
            }
            blocked
        };
        for (grp, arc, count) in blocked {
            if self.instances[iid].status != InstanceStatus::Running {
                break;
            }
            self.instances.get_mut(iid).unwrap().blocked_milestones.insert(grp.id.clone());
            self.touch_instance(iid);
            self.revision += 1;
            let payload = Value::map([
                ("group_id", grp.id.as_str().into()),
                ("code", "MILESTONE_BLOCKED".into()),
                ("count", (count as i64).into()),
                ("min_count", (grp.min_count as i64).into()),
                ("max_count", (grp.max_count as i64).into()),
                ("arc_id", arc.as_deref().map_or(Value::Null, Value::from)),
                ("fallback", grp.fallback.as_str().into()),
            ]);
            let event = self.emit_event(JournalEventType::GraphMilestoneBlocked, iid, None, None, payload, vec![], PUBLIC_POLICY);
            match &grp.fallback {
                crate::schema::MilestoneFallback::Record => {}
                crate::schema::MilestoneFallback::SetGate { gate_id } => {
                    self.instances.get_mut(iid).unwrap().active_gates.insert(gate_id.clone());
                    self.touch_instance(iid);
                    // Apply the authored fallback immediately at the boundary. It is a node with an eligibility gate,
                    // not a second name for the missing milestone. Resolve matching lit-true outcomes now so the
                    // completion pass can observe the same frontier as an uninterrupted run.
                    let content = self.content.clone();
                    let definition = &content.graphs[&self.instances[iid].graph_id];
                    for node in self.gate_nodes(iid, gate_id, definition) {
                        let outcome = self.fallback_outcome(iid, node, world);
                        if let Some(outcome) = outcome {
                            let occ_id = self.alloc_id("occurrence");
                            let repeat_key = node.id.clone();
                            self.instances.get_mut(iid).unwrap().occurrences.insert(
                                occ_id.clone(),
                                Occurrence {
                                    occurrence_id: occ_id.clone(),
                                    instance_id: iid.to_string(),
                                    node_id: node.id.clone(),
                                    status: OccurrenceStatus::Resolved,
                                    bindings: BTreeMap::new(),
                                    selected_tick: self.tick,
                                    deadline_tick: None,
                                    outcome_id: Some(outcome.id.clone()),
                                    exclusion_keys: Vec::new(),
                                    request_ids: Vec::new(),
                                    suspension_tokens: BTreeSet::new(),
                                    visibility_policy: node.visibility_policy.clone(),
                                    repeat_key,
                                },
                            );
                            let inst_mut = self.instances.get_mut(iid).unwrap();
                            *inst_mut.node_terminal_counts.entry(node.id.clone()).or_insert(0) += 1;
                            *inst_mut.repeat_terminal_counts.entry(node.id.clone()).or_insert(0) += 1;
                            *inst_mut.repeat_selected_counts.entry(node.id.clone()).or_insert(0) += 1;
                            self.revision += 1;
                            self.emit_event(
                                JournalEventType::NodeSelected,
                                iid,
                                Some(&node.id),
                                Some(&occ_id),
                                Value::map([
                                    ("occurrence_id", occ_id.as_str().into()),
                                    ("bindings", Value::Map(BTreeMap::new().into())),
                                ]),
                                vec![],
                                &node.visibility_policy,
                            );
                            self.emit_event(
                                JournalEventType::NodeResolved,
                                iid,
                                Some(&node.id),
                                Some(&occ_id),
                                Value::map([("outcome", outcome.id.as_str().into())]),
                                vec![],
                                &node.visibility_policy,
                            );
                        }
                    }
                }
                crate::schema::MilestoneFallback::Fail => self.fail_instance(iid, &format!("MILESTONE_BLOCKED: {}", grp.id), &event),
            }
        }
        Ok(())
    }

    /// Ends an instance as `failed` (spec 7.2) because a required milestone cannot be met: what it has in flight is
    /// invalidated (the condition it needed became impossible, spec 12) with its requests asked to cancel, and the
    /// holds and reservations it has are released.
    fn fail_instance(&mut self, iid: &str, reason: &str, cause: &str) {
        let (graph_id, open) = {
            let inst = self.instances.get_mut(iid).unwrap();
            inst.status = InstanceStatus::Failed;
            let mut open = Vec::new();
            for o in inst.occurrences.values_mut().filter(|o| !o.status.is_terminal()) {
                o.status = OccurrenceStatus::Invalidated;
                open.push((o.occurrence_id.clone(), o.node_id.clone(), o.visibility_policy.clone(), o.exclusion_keys.clone(), o.request_ids.clone()));
            }
            (inst.graph_id.clone(), open)
        };
        for (oid, nid, vis, keys, requests) in open {
            self.end_occurrence_holdings(&oid, &keys, &requests, RequestStatus::CancelRequested);
            let payload = Value::map([("occurrence_id", oid.as_str().into()), ("condition", Value::List(vec![])), ("edge_id", Value::Null)]);
            self.emit_event(JournalEventType::NodeInvalidated, iid, Some(&nid), Some(&oid), payload, vec![cause.to_string()], &vis);
        }
        let held: Vec<(String, String)> = self.holds.values().filter(|(i, _, _)| i == iid).map(|(_, r, e)| (r.clone(), e.clone())).collect();
        for (r, e) in held {
            self.release_hold(iid, &r, &e);
        }
        self.drop_from_index(iid);
        self.revision += 1;
        self.emit_event(JournalEventType::GraphFailed, iid, None, None, Value::map([("graph_id", graph_id.as_str().into()), ("reason", reason.into())]), vec![cause.to_string()], PUBLIC_POLICY);
    }

    /// The first narrative budget that has too little left for an occurrence of `node` in `instance_id` at the
    /// current tick, as the reason the candidate is left (spec 15.2 step 6).
    fn budget_refusal(&self, instance_id: &str, node: &NodeDef) -> Option<String> {
        let graph_id = &self.instances.get(instance_id)?.graph_id;
        self.cfg.budgets.iter().find_map(|b| {
            let account = b.account(instance_id, graph_id)?;
            let period = b.period(self.tick);
            let used = self.budget_use.get(&account).filter(|(p, _)| *p == period).map_or(0, |(_, u)| *u);
            (used.saturating_add(b.cost_of(node)) > b.capacity).then(|| format!("{BUDGET_EXHAUSTED}: {}", b.id))
        })
    }

    /// Spends what an occurrence of `node` in `instance_id` costs from each narrative budget it counts against, in
    /// the current period (a new period starts with nothing spent): `(account, used after, capacity)`.
    fn charge_budgets(&mut self, instance_id: &str, node: &NodeDef) -> Vec<(String, i64, i64)> {
        let Some(graph_id) = self.instances.get(instance_id).map(|i| i.graph_id.clone()) else { return Vec::new() };
        let mut spent = Vec::new();
        for b in &self.cfg.budgets {
            let Some(account) = b.account(instance_id, &graph_id) else { continue };
            let period = b.period(self.tick);
            let entry = self.budget_use.entry(account.clone()).or_insert((period, 0));
            if entry.0 != period {
                *entry = (period, 0);
            }
            entry.1 = entry.1.saturating_add(b.cost_of(node));
            spent.push((account, entry.1, b.capacity));
        }
        spent
    }

    /// The continuation token of the work the last epoch's limit left, if it left any (spec 19.1).
    pub fn continuation(&self) -> Option<&str> {
        self.continuation.as_ref().map(|c| c.token.as_str())
    }

    /// Records which candidates are waiting (spec 15.1 `age_adjustment`): one still a candidate, or eligible and
    /// deferred for a held key, waits from the tick it was first found so; one that is not is no longer waiting.
    fn note_waiting(&mut self, waiting: Vec<(u32, Label, bool)>) {
        let tick = self.tick;
        self.instances.sync();
        for (at, node, candidate) in waiting {
            let has = self.instances.row(at).eligible_since.contains(node);
            if candidate && !has {
                self.instances.row_mut(at).eligible_since.insert(node, tick);
            } else if !candidate && has {
                self.instances.row_mut(at).eligible_since.remove(node);
            }
        }
    }

    /// Adds to `attention` the rows the housekeeping has to look at now, and puts it in the order of the instances'
    /// ids: the rows written and the rows of the requests written since it was last asked, and, when the epoch
    /// begins, the rows with something due by this tick and those waiting on the world or the clock. Without the
    /// index, every row.
    fn gather_attention(&mut self, attention: &mut Vec<u32>, first: bool) {
        self.instances.sync();
        match self.outbox.take_changed() {
            None => self.instances.wake_all(),
            Some(ids) => {
                for id in ids {
                    if let Some(at) = self.outbox.instance(id).and_then(|instance| self.instances.row_of_text(instance)) {
                        self.instances.wake(at);
                    }
                }
            }
        }
        let mut rows = self.instances.take_changed(crate::table::HOUSEKEEPING);
        if !self.cfg.indexed_routing {
            self.attention = Attention::default();
            *attention = self.instances.rows_in_order().collect();
            return;
        }
        rows.append(&mut self.attention.carry);
        if first {
            while let Some(entry) = self.attention.due.first_entry() {
                if *entry.key() > self.tick {
                    break;
                }
                let (tick, due) = entry.remove_entry();
                for at in due {
                    if self.attention.filed.get(&at) == Some(&tick) {
                        self.attention.filed.remove(&at);
                    }
                    rows.push(at);
                }
            }
            rows.extend(&self.attention.outside);
        }
        if rows.is_empty() {
            return;
        }
        attention.append(&mut rows);
        attention.sort_unstable();
        attention.dedup();
        let table = &self.instances;
        attention.sort_by(|a, b| table.id_text(*a).cmp(table.id_text(*b)));
    }

    /// Files each row the housekeeping looked at under the next tick something of it falls due, and notes whether
    /// it waits on a condition that reads the world or the clock.
    fn refile_attention(&mut self, attention: &[u32]) {
        if !self.cfg.indexed_routing {
            return;
        }
        self.instances.sync();
        let tick = self.tick;
        let compiled = self.instances.compiled.clone();
        for at in attention {
            let inst = self.instances.row(*at);
            let graph = compiled.graph(inst.graph_row);
            let mut next: Option<Tick> = None;
            let mut note = |t: Tick| next = Some(next.map_or(t, |n| n.min(t)));
            for o in inst.occurrences.iter().filter(|o| !o.status.is_terminal()) {
                if let Some(deadline) = o.deadline_tick {
                    note(deadline);
                }
            }
            for ob in inst.obligations.iter().filter(|ob| ob.status == ObligationStatus::Open) {
                if ob.deadline_expired_tick.is_none() {
                    note(ob.deadline_tick);
                }
                for (step, after) in graph.and_then(|g| g.escalations.get(ob.def)).into_iter().flatten() {
                    if !ob.applied_escalations.contains(*step) {
                        note(ob.created_tick.saturating_add(*after));
                    }
                }
            }
            let outside = graph.map_or(false, |g| {
                g.watches_outside
                    && !inst.status.is_terminal()
                    && (inst.occurrences.iter().any(|o| !o.status.is_terminal() && g.node(o.node).and_then(|n| n.invalidation.as_ref()).map_or(false, |rule| rule.when.reads_outside()))
                        || inst.obligations.iter().any(|ob| ob.status == ObligationStatus::Open && g.resolutions.get(ob.def).map_or(false, |rcs| rcs.iter().any(|rc| rc.when.reads_outside()))))
            });
            match (outside, self.attention.outside.binary_search(at)) {
                (true, Err(i)) => self.attention.outside.insert(i, *at),
                (false, Ok(i)) => {
                    self.attention.outside.remove(i);
                }
                _ => {}
            }
            if let Some(next) = next {
                let next = next.max(tick + 1);
                if self.attention.filed.get(at) != Some(&next) {
                    self.attention.filed.insert(*at, next);
                    self.attention.due.entry(next).or_default().push(*at);
                }
            }
        }
    }

    /// The ids of the instance in row `at` and of the node in row `node` of its graph.
    fn candidate_ids(&self, at: u32, node: u16) -> (String, String) {
        let names = &self.instances.names;
        let nid = self.instances.compiled.graph(self.instances.graph_row_of(at)).map_or_else(String::new, |g| names.text(g.nodes[node as usize].label));
        (self.instances.id_text(at).to_string(), nid)
    }

    /// The node passed every check of its own and is left unselected for `reason`: evaluated again in the next round.
    fn leave(&mut self, at: u32, node: u16, reason: Reason) {
        self.event_index.leave_eligible(at, node, reason);
    }

    fn gate_nodes<'a>(&self, iid: &str, gate: &str, definition: &'a GraphDef) -> Vec<&'a NodeDef> {
        let Some(key) = self.instances.names.find(gate) else { return Vec::new() };
        let at = self.instances.row_of_text(iid).unwrap();
        let graph = self.instances.compiled.graph(self.instances.graph_row_of(at)).unwrap();
        graph.by_gate.get(&key).into_iter().flatten().map(|node| &definition.nodes[self.instances.names.name(*node)]).collect()
    }

    fn fallback_outcome<'a>(&mut self, iid: &str, node: &'a NodeDef, world: &dyn WorldView) -> Option<&'a crate::schema::OutcomeDef> {
        self.instances.sync();
        let names = &self.instances.names;
        let inst = self.instances.row(self.instances.row_of_text(iid)?);
        let compiled = self.instances.compiled.graph(inst.graph_row)?.node(names.find(&node.id)?)?;
        if inst.occurrences.iter().any(|o| o.node == compiled.label) { return None; }
        let none = Bound::new();
        let cx = EvalCx { world, names, inst, bindings: &none, request_status: None };
        compiled.outcomes.iter().position(|p| cx.run(p).0 == TriBool::True).map(|at| &node.outcomes[at])
    }

    /// Two or more hard candidate constraints hold for a node at once (spec 14): the conflict is recorded, once for
    /// the node, and the graph's declared fallback is taken. `held` is the constraints, each with its reason code.
    fn constraint_conflict(&mut self, iid: &str, nid: &str, held: &[(String, String)], world: &dyn WorldView) {
        let content = self.content.clone();
        let Some(graph) = self.instances.get(iid).and_then(|i| content.graphs.get(&i.graph_id)) else { return };
        let already_recorded = self.journal.iter().any(|e| e.event_type == JournalEventType::ConstraintConflict.as_str() && e.instance_id == iid && e.node_id.as_deref() == Some(nid));
        if !already_recorded {
            self.emit_event(
                JournalEventType::ConstraintConflict,
                iid,
                Some(nid),
                None,
                Value::map([
                    ("constraints", Value::List(held.iter().map(|(id, _)| id.as_str().into()).collect())),
                    ("reason_codes", Value::List(held.iter().map(|(_, code)| code.as_str().into()).collect())),
                    ("phase", "candidate".into()),
                    ("target", nid.into()),
                    ("fallback", graph.constraint_fallback.as_str().into()),
                ]),
                vec![],
                PUBLIC_POLICY,
            );
        }
        let crate::schema::MilestoneFallback::SetGate { gate_id } = &graph.constraint_fallback else { return };
        self.instances.get_mut(iid).unwrap().active_gates.insert(gate_id.clone());
        for fallback in self.gate_nodes(iid, gate_id, graph) {
            let outcome = self.fallback_outcome(iid, fallback, world);
            let Some(outcome) = outcome else { continue };
            let occ_id = self.alloc_id("occurrence");
            let repeat_key = fallback.id.clone();
            self.instances.get_mut(iid).unwrap().occurrences.insert(
                occ_id.clone(),
                Occurrence {
                    occurrence_id: occ_id.clone(),
                    instance_id: iid.to_string(),
                    node_id: fallback.id.clone(),
                    status: OccurrenceStatus::Resolved,
                    bindings: BTreeMap::new(),
                    selected_tick: self.tick,
                    deadline_tick: None,
                    outcome_id: Some(outcome.id.clone()),
                    exclusion_keys: Vec::new(),
                    request_ids: Vec::new(),
                    suspension_tokens: BTreeSet::new(),
                    visibility_policy: fallback.visibility_policy.clone(),
                    repeat_key,
                },
            );
            let inst_mut = self.instances.get_mut(iid).unwrap();
            *inst_mut.node_terminal_counts.entry(fallback.id.clone()).or_insert(0) += 1;
            *inst_mut.repeat_terminal_counts.entry(fallback.id.clone()).or_insert(0) += 1;
            *inst_mut.repeat_selected_counts.entry(fallback.id.clone()).or_insert(0) += 1;
            self.revision += 1;
            self.emit_event(JournalEventType::NodeSelected, iid, Some(&fallback.id), Some(&occ_id), Value::map([("occurrence_id", occ_id.as_str().into())]), vec![], &fallback.visibility_policy);
            self.emit_event(JournalEventType::NodeResolved, iid, Some(&fallback.id), Some(&occ_id), Value::map([("outcome", outcome.id.as_str().into())]), vec![], &fallback.visibility_policy);
        }
    }

    /// Holds the finding on rows that an instance does not resolve to what the text records say: a development
    /// build's check.
    fn check_unresolved(&self, iid: &str, world: &dyn WorldView) {
        let inst = &self.instances[iid];
        let Some(graph) = self.content.graphs.get(&inst.graph_id) else { return };
        let blocked = graph.constraints.iter().any(|c| {
            c.evaluation_phase == crate::schema::ConstraintPhase::Completion && c.hard && c.is_active_at(self.tick) && c.applies_to(None, None) && evaluate_cond(&c.condition, world, inst, &BTreeMap::new(), None).value == TriBool::True
        });
        let resolves = !blocked
            && inst.status == InstanceStatus::Running
            && !inst.obligations.values().any(|o| o.closure_required && !o.status.is_terminal())
            && !inst.occurrences.is_empty()
            && evaluate_cond(&graph.completion_condition, world, inst, &BTreeMap::new(), None).value == TriBool::True;
        assert!(!resolves, "instance {iid} resolves on the text records and not on its row");
    }

    /// Holds the verdict the scheduler reached on rows to the one the same procedure reaches on the text records: a
    /// development build's check that the compiled form says what the declared form does.
    fn check_verdict(&self, world: &dyn WorldView, inst: &crate::table::InstanceRow, node: Label, verdict: &Verdict, leaves: usize) {
        let names = &self.instances.names;
        let text = inst.to_text(names);
        let Some(graph) = self.content.graphs.get(&text.graph_id) else { return };
        let Some(def) = graph.nodes.get(names.name(node)) else { return };
        let mut text_leaves = 0usize;
        let by_text = Self::evaluate_node(&self.cfg, self.tick, &self.reservations, &self.instances, None, world, graph, &text, def, &mut text_leaves);
        let same = match (verdict, &by_text) {
            (Verdict::Left(a), NodeVerdict::Left(b)) => a.text(names) == *b,
            (Verdict::Candidate { terms, bindings, keys, roles }, NodeVerdict::Candidate { terms: t, bindings: b, keys: k, roles: r }) => {
                terms.score() == t.score() && crate::table::bound_to(bindings, names) == *b && keys == k && roles == r
            }
            _ => false,
        };
        let shown = |v: &NodeVerdict| match v {
            NodeVerdict::Left(why) => why.clone(),
            NodeVerdict::Candidate { terms, .. } => format!("candidate {}", terms.score()),
        };
        let on_rows = match verdict {
            Verdict::Left(why) => why.text(names),
            Verdict::Candidate { terms, .. } => format!("candidate {}", terms.score()),
        };
        assert!(same, "node {} of {}: on rows {on_rows}, on the text records {}", names.name(node), text.instance_id, shown(&by_text));
        assert_eq!(leaves, text_leaves, "node {} of {}: the compiled conditions read a different number of leaves", names.name(node), text.instance_id);
    }

    /// One node of one running instance at the current frontier (spec 15.2 steps 2 to 4): a candidate with its
    /// score and provisional bindings, or the first reason it is not one. Adds the predicate leaves it read to
    /// `predicates`.
    #[allow(clippy::too_many_arguments)]
    fn evaluate_node(
        cfg: &DomainConfig,
        tick: Tick,
        reservations: &Reservations,
        instances: &InstanceTable,
        point: Option<&mut dyn DecisionPoint>,
        world: &dyn WorldView,
        graph: &GraphDef,
        inst: &GraphInstance,
        node: &NodeDef,
        predicates: &mut usize,
    ) -> NodeVerdict {
        let nid = &node.id;
        // The repeat limit, as far as it can be known before the roles are bound (a limit per binding is checked
        // once they are).
        if !Self::repeat_allows_at(tick, inst, node, None) {
            return NodeVerdict::Left("REPEAT_EXHAUSTED".into());
        }
        // Check `Requires` edges (AT-08)
        if !Self::requires_met(graph, instances, inst, nid, None) {
            return NodeVerdict::Left("DEPENDENCY_BLOCKED".into());
        }
        // A node a `suspends` edge holds a token on starts nothing (spec 10).
        if let Some(tokens) = inst.node_suspensions.get(nid).filter(|t| !t.is_empty()) {
            return NodeVerdict::Left(format!("{SUSPENDED}: {}", tokens.iter().cloned().collect::<Vec<_>>().join(", ")));
        }
        if let Some(edge) = Self::excluded_by(graph, instances, inst, nid, None) {
            return NodeVerdict::Left(format!("{EXCLUDED_BY_EDGE}: {edge}"));
        }
        // Resolve provisional bindings (AT-10, AT-12).
        let (bindings, roles, _) = match Self::resolve_roles(cfg, point, world, graph, inst, node) {
            Ok(resolved) => resolved,
            Err(e) if e.message == BINDING_SEARCH_LIMIT => return NodeVerdict::Left(BINDING_SEARCH_LIMIT.into()),
            Err(e) => return NodeVerdict::Left(format!("BINDING_UNAVAILABLE: {}", e.message)),
        };
        // The edges that read the occurrences bound as this one is (spec 10: same binding key) can be read now.
        if !Self::requires_met(graph, instances, inst, nid, Some(&bindings)) {
            return NodeVerdict::Left("DEPENDENCY_BLOCKED".into());
        }
        if let Some(edge) = Self::excluded_by(graph, instances, inst, nid, Some(&bindings)) {
            return NodeVerdict::Left(format!("{EXCLUDED_BY_EDGE}: {edge}"));
        }
        if !Self::repeat_allows_at(tick, inst, node, Some(&bindings)) {
            return NodeVerdict::Left("REPEAT_EXHAUSTED".into());
        }
        // Evaluate 3-valued eligibility (AT-03, AT-04, AT-05: only True authorizes selection)
        let ev = evaluate_cond(&node.eligibility, world, inst, &bindings, None);
        *predicates += ev.leaves.len();
        if ev.value != TriBool::True {
            if graph.effective_policy(node) == ControlPolicy::Scripted
                && matches!(node.alternate_disposition, Some(crate::schema::ScriptedAlternate::Outcome { .. }))
            {
                // Scripted nodes may take their authored alternate outcome when their external prerequisite is unsatisfied.
            } else {
                return NodeVerdict::Left(format!("ELIGIBILITY_{}", ev.value.as_str().to_uppercase()));
            }
        }
        // Evaluate hard & soft constraints (AT-14)
        let mut soft_pen = 0i64;
        for c in &graph.constraints {
            if c.evaluation_phase == crate::schema::ConstraintPhase::Outcome
                || c.evaluation_phase == crate::schema::ConstraintPhase::Completion
                || !c.is_active_at(tick)
                || !c.applies_to(Some(nid.as_str()), Some(node.arc_id.as_str()))
            {
                continue;
            }
            let held = evaluate_cond(&c.condition, world, inst, &bindings, None);
            *predicates += held.leaves.len();
            if held.value == TriBool::True {
                if c.hard {
                    return NodeVerdict::Left(c.reason_code.clone());
                } else if c.severity == crate::schema::ConstraintSeverity::Soft {
                    soft_pen = soft_pen.saturating_add(c.soft_penalty);
                }
            }
        }
        // Check shared exclusion keys (AT-09)
        let keys = Self::exclusion_keys_of(graph, &inst.instance_id, node, &bindings);
        if keys.iter().any(|k| reservations.contains_key(k)) {
            return NodeVerdict::Left(EXCLUSION_RESERVED.into());
        }
        // The reference score with the configured weights (spec 15.1, AT-13), with its terms.
        match Self::score_terms(&cfg.score, tick, graph, inst, node, soft_pen) {
            Ok(terms) => NodeVerdict::Candidate { terms, bindings, roles, keys },
            Err(why) => NodeVerdict::Left(why),
        }
    }

    /// The terms of a candidate's score under `policy` (spec 15.1). Committed data only: the node, the instance's
    /// urgency, open obligations, selections and the tick it has been a candidate since, and the soft penalty.
    fn score_terms(policy: &ScorePolicy, tick: Tick, graph: &GraphDef, inst: &GraphInstance, node: &NodeDef, soft_pen: i64) -> std::result::Result<ScoreTerms, String> {
        let nid = &node.id;
        // The obligations the node can dispose of: by an effect of its start or an outcome, or a `resolves` edge from it.
        let disposes = |ob_def: &str| {
            let by_effect = node.start_effects.iter().chain(node.outcomes.iter().flat_map(|o| o.effects.iter())).any(|e| matches!(e, NarrativeEffect::DisposeObligation { obligation_def_id, .. } if obligation_def_id == ob_def));
            by_effect || graph.edges.iter().any(|e| e.kind == EdgeKind::Resolves && e.source_node == *nid && e.token.as_deref() == Some(ob_def))
        };
        let obligations: i64 = inst
            .obligations
            .values()
            .filter(|o| o.status == ObligationStatus::Open && disposes(&o.definition_id))
            .fold(0i64, |sum, o| sum.saturating_add(o.priority));
        let age = inst.eligible_since.get(nid).map_or(0, |since| (tick - since).clamp(0, policy.max_age_ticks));
        Ok(ScoreTerms {
            base_priority: policy.term("base_priority", node.priority, policy.base_priority_weight)?,
            urgency_adjustment: policy.term("urgency_adjustment", inst.urgency_adjustments.get(nid).copied().unwrap_or(0), policy.urgency_weight)?,
            obligation_adjustment: policy.term("obligation_adjustment", obligations, policy.obligation_weight)?,
            context_adjustment: policy.term("context_adjustment", soft_pen.saturating_neg(), policy.context_weight)?,
            age_adjustment: policy.term("age_adjustment", age, policy.age_weight)?,
            recurrence_penalty: policy.term("recurrence_penalty", i64::from(inst.node_selected_counts.get(nid).copied().unwrap_or(0)), policy.recurrence_weight)?,
            cost_penalty: policy.term("cost_penalty", node.cost, policy.cost_weight)?,
        })
    }

    fn outcome_rows(&mut self, iid: &str, oid: &str) -> (&crate::compiled::CGraph, usize, usize) {
        self.instances.sync();
        let row = self.instances.row(self.instances.row_of_text(iid).expect("live instance"));
        let at = row.occurrence_index(oid).expect("live occurrence");
        let graph = self.instances.compiled.graph(row.graph_row).expect("instance graph");
        let node = graph.node_row(row.occurrences[at].node).expect("occurrence node");
        (graph, node as usize, at)
    }

    /// Run outcome gates before the outcomes themselves. The declared order
    /// determines both the first suspension reason and ambiguous-result handling.
    fn match_outcomes<'a>(
        &mut self, iid: &str, oid: &str, world: &dyn WorldView, status: Option<&str>, def: &'a NodeDef,
    ) -> Result<Option<(bool, Vec<&'a crate::schema::OutcomeDef>)>> {
        let (_, node_at, occ_at) = self.outcome_rows(iid, oid);
        let at = self.instances.row_of_text(iid).unwrap();
        let row = self.instances.row(at);
        let graph = self.instances.compiled.graph(row.graph_row).unwrap();
        let node = &graph.nodes[node_at];
        let cx = EvalCx { world, names: &self.instances.names, inst: row, bindings: &row.occurrences[occ_at].bindings, request_status: status };
        for &index in &node.outcome_constraints {
            let c = &graph.constraints[index as usize];
            if c.is_active_at(self.tick) && cx.run(&c.condition).0 == TriBool::True {
                let reason = c.reason_code.to_string();
                let occ = self.instances.get_mut(iid).unwrap().occurrences.get_mut(oid).unwrap();
                occ.transition(OccurrenceStatus::Suspended)?;
                occ.suspension_tokens.insert(reason);
                return Ok(None);
            }
        }
        let alternate = status.is_none() && def.policy == ControlPolicy::Scripted && cx.run(&node.eligibility).0 != TriBool::True;
        if alternate && matches!(&def.alternate_disposition, Some(crate::schema::ScriptedAlternate::Outcome { outcome }) if def.outcomes.iter().any(|o| o.id == *outcome)) {
            return Ok(Some((true, Vec::new())));
        }
        let matched = node.outcomes.iter().zip(&def.outcomes).filter_map(|(prog, out)| (cx.run(prog).0 == TriBool::True).then_some(out)).collect();
        Ok(Some((false, matched)))
    }

    fn evaluate_immediate_outcomes(
        &mut self,
        iid: &str,
        occ_id: &str,
        nid: &str,
        node: &NodeDef,
        world: &dyn WorldView,
        bindings: &BTreeMap<String, Vec<String>>,
    ) -> Result<()> {
        let Some((alternate, mut matched)) = self.match_outcomes(iid, occ_id, world, None, node)? else { return Ok(()) };
        if alternate {
            if let Some(crate::schema::ScriptedAlternate::Outcome { outcome }) = node.alternate_disposition.as_ref() {
                if let Some(out) = node.outcomes.iter().find(|o| o.id == *outcome) {
                    let excl_keys = {
                        let inst = self.instances.get_mut(iid).unwrap();
                        let occ = inst.occurrences.get_mut(occ_id).unwrap();
                        occ.transition(OccurrenceStatus::Resolved)?;
                        occ.outcome_id = Some(out.id.clone());
                        *inst.node_terminal_counts.entry(nid.to_string()).or_insert(0) += 1;
                        *inst.repeat_terminal_counts.entry(occ.repeat_key.clone()).or_insert(0) += 1;
                        occ.exclusion_keys.clone()
                    };
                    for k in excl_keys {
                        self.reservations.release(&k, occ_id);
                    }
                    self.apply_effects(iid, occ_id, nid, &out.effects, bindings)?;
                    let resolved = self.emit_event(JournalEventType::NodeResolved, iid, Some(nid), Some(occ_id), Value::map([
                        ("outcome", out.id.as_str().into()),
                        ("alternate_disposition", true.into()),
                    ]), vec![], &node.visibility_policy);
                    self.process_effect_edges(iid, occ_id, &resolved)?;
                    self.emit_event(JournalEventType::ScriptedAlternate, iid, Some(nid), Some(occ_id), Value::map([("disposition", "outcome".into()), ("outcome", out.id.as_str().into())]), vec![], &node.visibility_policy);
                    return Ok(());
                }
            }
        }
        if matched.len() > 1 {
            if matched.iter().all(|o| o.order.is_some()) {
                matched.sort_by_key(|o| o.order.unwrap());
            } else {
                self.emit_event(JournalEventType::OutcomeAmbiguous, iid, Some(nid), Some(occ_id), Value::map([("code", "AMBIGUOUS_OUTCOME".into())]), vec![], PUBLIC_POLICY);
                return Ok(());
            }
        }
        let chosen = matched.first().map(|o| (o.id.clone(), o.effects.clone()));
        if let Some((out_id, effects)) = chosen {
            let excl_keys = {
                let inst = self.instances.get_mut(iid).unwrap();
                let occ = inst.occurrences.get_mut(occ_id).unwrap();
                occ.transition(OccurrenceStatus::Resolved)?;
                occ.outcome_id = Some(out_id.clone());
                *inst.node_terminal_counts.entry(nid.to_string()).or_insert(0) += 1;
                *inst.repeat_terminal_counts.entry(occ.repeat_key.clone()).or_insert(0) += 1;
                occ.exclusion_keys.clone()
            };
            for k in excl_keys {
                self.reservations.release(&k, occ_id);
            }
            self.apply_effects(iid, occ_id, nid, &effects, bindings)?;
            let resolved = self.emit_event(JournalEventType::NodeResolved, iid, Some(nid), Some(occ_id), Value::map([("outcome", out_id.as_str().into())]), vec![], &node.visibility_policy);
            self.process_effect_edges(iid, occ_id, &resolved)?;
        }
        Ok(())
    }

    fn apply_effects(
        &mut self,
        iid: &str,
        occ_id: &str,
        nid: &str,
        effects: &[NarrativeEffect],
        bindings: &BTreeMap<String, Vec<String>>,
    ) -> Result<usize> {
        let mut reqs = 0usize;
        // A request carries its occurrence's deadline (spec 16: "creation tick, deadline").
        let deadline_tick = self.instances.get(iid).and_then(|i| i.occurrences.get(occ_id)).and_then(|o| o.deadline_tick);
        for ef in effects {
            match ef {
                NarrativeEffect::EstablishAssertion { proposition, perspective } => {
                    let aid = self.alloc_id("assertion");
                    self.instances.get_mut(iid).unwrap().assertions.insert(
                        aid.clone(),
                        AssertionRecord {
                            assertion_id: aid.clone(),
                            proposition: proposition.clone(),
                            perspective: perspective.clone(),
                            kind: AssertionKind::Belief,
                            supporting_refs: Vec::new(),
                            creation_event_id: None,
                            active: true,
                            created_tick: self.tick,
                            supersedes: None,
                        },
                    );
                    let ev_id = self.emit_event(JournalEventType::AssertionEstablished, iid, Some(nid), Some(occ_id), Value::map([("assertion_id", aid.as_str().into()), ("proposition", proposition.as_str().into())]), vec![], PUBLIC_POLICY);
                    if let Some(a) = self.instances.get_mut(iid).and_then(|i| i.assertions.get_mut(&aid)) {
                        a.creation_event_id = Some(ev_id);
                    }
                }
                NarrativeEffect::EstablishAssertionDetailed { proposition, perspective, kind, supporting_refs } => {
                    let aid = self.alloc_id("assertion");
                    self.instances.get_mut(iid).unwrap().assertions.insert(
                        aid.clone(),
                        AssertionRecord {
                            assertion_id: aid.clone(),
                            proposition: proposition.clone(),
                            perspective: perspective.clone(),
                            kind: *kind,
                            supporting_refs: supporting_refs.clone(),
                            creation_event_id: None,
                            active: true,
                            created_tick: self.tick,
                            supersedes: None,
                        },
                    );
                    let ev_id = self.emit_event(JournalEventType::AssertionEstablished, iid, Some(nid), Some(occ_id), Value::map([("assertion_id", aid.as_str().into()), ("proposition", proposition.as_str().into())]), vec![], PUBLIC_POLICY);
                    if let Some(a) = self.instances.get_mut(iid).and_then(|i| i.assertions.get_mut(&aid)) {
                        a.creation_event_id = Some(ev_id);
                    }
                }
                NarrativeEffect::SupersedeAssertion { old_proposition, new_proposition, perspective } => {
                    // AT-32: Link new assertion to old assertion without deleting history.
                    let old_id = self.instances[iid]
                        .assertions
                        .values()
                        .find(|a| a.proposition == *old_proposition && a.active)
                        .map(|a| a.assertion_id.clone());
                    if let Some(oid) = &old_id {
                        self.instances.get_mut(iid).unwrap().assertions.get_mut(oid).unwrap().active = false;
                    }
                    let aid = self.alloc_id("assertion");
                    self.instances.get_mut(iid).unwrap().assertions.insert(
                        aid.clone(),
                        AssertionRecord {
                            assertion_id: aid.clone(),
                            proposition: new_proposition.clone(),
                            perspective: perspective.clone(),
                            kind: AssertionKind::Belief,
                            supporting_refs: Vec::new(),
                            creation_event_id: None,
                            active: true,
                            created_tick: self.tick,
                            supersedes: old_id,
                        },
                    );
                    let ev_id = self.emit_event(JournalEventType::AssertionReinterpreted, iid, Some(nid), Some(occ_id), Value::map([("assertion_id", aid.as_str().into())]), vec![], PUBLIC_POLICY);
                    if let Some(a) = self.instances.get_mut(iid).and_then(|i| i.assertions.get_mut(&aid)) {
                        a.creation_event_id = Some(ev_id);
                    }
                }
                NarrativeEffect::SupersedeAssertionDetailed { old_proposition, new_proposition, perspective, kind, supporting_refs } => {
                    let old_id = self.instances[iid]
                        .assertions
                        .values()
                        .find(|a| a.proposition == *old_proposition && a.active)
                        .map(|a| a.assertion_id.clone());
                    if let Some(oid) = &old_id {
                        self.instances.get_mut(iid).unwrap().assertions.get_mut(oid).unwrap().active = false;
                    }
                    let aid = self.alloc_id("assertion");
                    self.instances.get_mut(iid).unwrap().assertions.insert(
                        aid.clone(),
                        AssertionRecord {
                            assertion_id: aid.clone(),
                            proposition: new_proposition.clone(),
                            perspective: perspective.clone(),
                            kind: *kind,
                            supporting_refs: supporting_refs.clone(),
                            creation_event_id: None,
                            active: true,
                            created_tick: self.tick,
                            supersedes: old_id,
                        },
                    );
                    let ev_id = self.emit_event(JournalEventType::AssertionReinterpreted, iid, Some(nid), Some(occ_id), Value::map([("assertion_id", aid.as_str().into())]), vec![], PUBLIC_POLICY);
                    if let Some(a) = self.instances.get_mut(iid).and_then(|i| i.assertions.get_mut(&aid)) {
                        a.creation_event_id = Some(ev_id);
                    }
                }
                NarrativeEffect::OpenObligation { obligation_def_id } => {
                    let graph_id = self.instances[iid].graph_id.clone();
                    if let Some(odef) = self.content.graphs[&graph_id].obligations.get(obligation_def_id).cloned() {
                        let priority = self.content.graphs[&graph_id].obligation_priorities.get(obligation_def_id).copied().unwrap_or(0);
                        let ob_id = self.alloc_id("obligation");
                        self.instances.get_mut(iid).unwrap().obligations.insert(
                            ob_id.clone(),
                            ObligationRecord {
                                obligation_id: ob_id.clone(),
                                definition_id: odef.id,
                                instance_id: iid.into(),
                                opening_occurrence_id: occ_id.into(),
                                opening_event_id: None,
                                relevant_bindings: bindings.clone(),
                                status: ObligationStatus::Open,
                                disposition: None,
                                created_tick: self.tick,
                                deadline_tick: self.tick + odef.deadline_ticks,
                                deadline_expired_tick: None,
                                closure_required: odef.closure_required,
                                applied_escalations: BTreeSet::new(),
                                priority,
                            },
                        );
                        // The same history record as an obligation opened by its definition's `open_on`.
                        let ev_id = self.emit_event(JournalEventType::ObligationOpened, iid, None, Some(occ_id), Value::map([("obligation_id", ob_id.as_str().into())]), vec![], PUBLIC_POLICY);
                        if let Some(o) = self.instances.get_mut(iid).and_then(|i| i.obligations.get_mut(&ob_id)) {
                            o.opening_event_id = Some(ev_id);
                        }
                    }
                }
                NarrativeEffect::DisposeObligation { obligation_def_id, disposition, terminal_status } => {
                    if !terminal_status.is_terminal() {
                        return Err(NexusError::new(
                            ErrorCode::InvalidSchema,
                            format!("dispose_obligation effect on {nid} uses non-terminal status {}", terminal_status.as_str()),
                        ));
                    }
                    let graph_id = self.instances[iid].graph_id.clone();
                    if let Some(g) = self.content.graphs.get(&graph_id) {
                        if let Some(def) = g.obligations.get(obligation_def_id) {
                            if !def.permitted_dispositions.contains(disposition) {
                                return Err(NexusError::new(
                                    ErrorCode::PreconditionFailed,
                                    format!("obligation {obligation_def_id} does not permit disposition {disposition:?}"),
                                ));
                            }
                            if let Some(expected) = g.obligation_disposition_states.get(obligation_def_id).and_then(|m| m.get(disposition)) {
                                if expected != terminal_status {
                                    return Err(NexusError::new(
                                        ErrorCode::PreconditionFailed,
                                        format!("obligation {obligation_def_id} maps disposition {disposition:?} to {}, not {}", expected.as_str(), terminal_status.as_str()),
                                    ));
                                }
                            }
                        }
                    }
                    let inst = self.instances.get_mut(iid).unwrap();
                    // The oldest open obligation of this definition: the one opened first is answered first, whatever
                    // order the obligation ids sort in.
                    let target = inst
                        .obligations
                        .values()
                        .filter(|o| o.definition_id == *obligation_def_id && !o.status.is_terminal())
                        .min_by_key(|o| (o.created_tick, o.obligation_id.trim_start_matches("obligation:").parse::<u64>().unwrap_or(u64::MAX), o.obligation_id.clone()))
                        .map(|o| o.obligation_id.clone());
                    if let Some(ob) = target.and_then(|t| inst.obligations.values_mut().find(|o| o.obligation_id == t)) {
                        ob.status = *terminal_status;
                        ob.disposition = Some(disposition.clone());
                        let ob_id = ob.obligation_id.clone();
                        inst.terminal_outcome = Some(disposition.clone());
                        // The disposal is journaled as a command's or an edge's is (spec 30.1 invariant 8).
                        let payload = Value::map([("obligation_id", ob_id.as_str().into()), ("disposition", disposition.as_str().into())]);
                        self.emit_event(JournalEventType::ObligationDisposed, iid, Some(nid), Some(occ_id), payload, vec![], PUBLIC_POLICY);
                    }
                }
                NarrativeEffect::RequestWorldAction { action_type, actor_role, parameters } => {
                    // AT-38: Analysis mode never dispatches live external requests.
                    if self.analysis_mode {
                        self.emit_event(
                            JournalEventType::PolicyBlocked,
                            iid,
                            Some(nid),
                            Some(occ_id),
                            Value::map([
                                ("reason", "OBSERVATIONAL_PROFILE".into()),
                                ("policy", "observational".into()),
                                ("action_type", action_type.as_str().into()),
                            ]),
                            vec![],
                            PUBLIC_POLICY,
                        );
                        continue;
                    }
                    let req_id = self.alloc_id("request");
                    let mut params = parameters.clone();
                    if let (Some(ar), Value::Map(m)) = (actor_role, &mut params) {
                        if let Some(actor) = bindings.get(ar).and_then(|v| v.first()) {
                            m.insert("actor_id".into(), actor.as_str().into());
                        }
                    }
                    let payload_hash = json::hash(&params);
                    let binding_references = self.build_binding_references(iid, bindings);
                    self.outbox.insert(
                        req_id.clone(),
                        ExternalRequest {
                            request_id: req_id.clone(),
                            instance_id: iid.into(),
                            occurrence_id: occ_id.into(),
                            target_adapter: "world".into(),
                            action_type: action_type.clone(),
                            parameters: params,
                            payload_hash,
                            binding_references,
                            schema_version: ExternalRequest::SCHEMA_VERSION,
                            expected_provider_revision: self.world_revision.clone(),
                            created_tick: self.tick,
                            deadline_tick,
                            correlation_id: occ_id.into(),
                            status: RequestStatus::Pending,
                            result_payload: Value::Null,
                            attempt: 1,
                        },
                    );
                    self.instances.get_mut(iid).unwrap().occurrences.get_mut(occ_id).unwrap().request_ids.push(req_id);
                    reqs += 1;
                }
                NarrativeEffect::RequestHostTask { task_type, parameters } => {
                    if self.analysis_mode {
                        continue;
                    }
                    let req_id = self.alloc_id("request");
                    let payload_hash = json::hash(parameters);
                    let binding_references = self.build_binding_references(iid, bindings);
                    self.outbox.insert(
                        req_id.clone(),
                        ExternalRequest {
                            request_id: req_id.clone(),
                            instance_id: iid.into(),
                            occurrence_id: occ_id.into(),
                            target_adapter: "host".into(),
                            action_type: task_type.clone(),
                            parameters: parameters.clone(),
                            payload_hash,
                            binding_references,
                            schema_version: ExternalRequest::SCHEMA_VERSION,
                            expected_provider_revision: None,
                            created_tick: self.tick,
                            deadline_tick,
                            correlation_id: occ_id.into(),
                            status: RequestStatus::Pending,
                            result_payload: Value::Null,
                            attempt: 1,
                        },
                    );
                    self.instances.get_mut(iid).unwrap().occurrences.get_mut(occ_id).unwrap().request_ids.push(req_id);
                    reqs += 1;
                }
                NarrativeEffect::RequestDisclosure { audience_id, content_ref, parameters } => {
                    if self.analysis_mode {
                        continue;
                    }
                    let req_id = self.alloc_id("request");
                    let params = Value::map([
                        ("audience_id", audience_id.as_str().into()),
                        ("content_ref", content_ref.as_str().into()),
                        ("data", parameters.clone()),
                    ]);
                    let payload_hash = json::hash(&params);
                    let binding_references = self.build_binding_references(iid, bindings);
                    self.outbox.insert(
                        req_id.clone(),
                        ExternalRequest {
                            request_id: req_id.clone(),
                            instance_id: iid.into(),
                            occurrence_id: occ_id.into(),
                            target_adapter: "disclosure".into(),
                            action_type: DISCLOSE.into(),
                            parameters: params,
                            payload_hash,
                            binding_references,
                            schema_version: ExternalRequest::SCHEMA_VERSION,
                            expected_provider_revision: None,
                            created_tick: self.tick,
                            deadline_tick,
                            correlation_id: occ_id.into(),
                            status: RequestStatus::Pending,
                            result_payload: Value::Null,
                            attempt: 1,
                        },
                    );
                    self.instances.get_mut(iid).unwrap().occurrences.get_mut(occ_id).unwrap().request_ids.push(req_id);
                    reqs += 1;
                }
                NarrativeEffect::RequestDisclosureDetailed {
                    audience_id,
                    content_ref,
                    permitted_facts,
                    perspective,
                    parameters,
                    ack_schema,
                } => {
                    if self.analysis_mode {
                        continue;
                    }
                    let req_id = self.alloc_id("request");
                    let mut pmap = BTreeMap::from([
                        ("audience_id".into(), audience_id.as_str().into()),
                        ("content_ref".into(), content_ref.as_str().into()),
                        ("data".into(), parameters.clone()),
                        ("permitted_facts".into(), Value::List(permitted_facts.iter().map(|f| f.as_str().into()).collect())),
                    ]);
                    if let Some(p) = perspective {
                        pmap.insert("perspective".into(), p.as_str().into());
                    }
                    if let Some(schema) = ack_schema {
                        pmap.insert("ack_schema".into(), schema.clone());
                    }
                    let params = Value::Map(pmap.into());
                    let payload_hash = json::hash(&params);
                    let binding_references = self.build_binding_references(iid, bindings);
                    self.outbox.insert(
                        req_id.clone(),
                        ExternalRequest {
                            request_id: req_id.clone(),
                            instance_id: iid.into(),
                            occurrence_id: occ_id.into(),
                            target_adapter: "disclosure".into(),
                            action_type: DISCLOSE.into(),
                            parameters: params,
                            payload_hash,
                            binding_references,
                            schema_version: ExternalRequest::SCHEMA_VERSION,
                            expected_provider_revision: None,
                            created_tick: self.tick,
                            deadline_tick,
                            correlation_id: occ_id.into(),
                            status: RequestStatus::Pending,
                            result_payload: Value::Null,
                            attempt: 1,
                        },
                    );
                    self.instances.get_mut(iid).unwrap().occurrences.get_mut(occ_id).unwrap().request_ids.push(req_id);
                    reqs += 1;
                }
                NarrativeEffect::AdjustUrgency { node_id, delta } => {
                    *self.instances.get_mut(iid).unwrap().urgency_adjustments.entry(node_id.clone()).or_insert(0) += *delta;
                }
                NarrativeEffect::SetGate { gate_id } => {
                    self.instances.get_mut(iid).unwrap().active_gates.insert(gate_id.clone());
                }
                NarrativeEffect::ClearGate { gate_id } => {
                    self.instances.get_mut(iid).unwrap().active_gates.remove(gate_id);
                }
            }
        }
        Ok(reqs)
    }

    /// Whether the node may be selected now under its repeat policy (spec 12.1, AT-16, AT-17), as far as `bindings`
    /// let it be known: the count and the cooldown are kept per repeat key, so a limit per binding is each
    /// entity's own. A binding-scoped limit with no bindings yet is not decided here. Whatever count the policy
    /// uses, as many occurrences as `max_count` may not be in flight for one key at once ("a once-only node shall
    /// not produce multiple concurrent occurrences for the same repeat key").
    fn repeat_allows(&self, inst: &GraphInstance, node: &NodeDef, bindings: Option<&BTreeMap<String, Vec<String>>>) -> bool {
        Self::repeat_allows_at(self.tick, inst, node, bindings)
    }

    fn repeat_allows_at(tick: Tick, inst: &GraphInstance, node: &NodeDef, bindings: Option<&BTreeMap<String, Vec<String>>>) -> bool {
        let Some(key) = node.repeat.scope.key(&node.id, bindings) else { return true };
        let count = if node.repeat.count_on_select {
            inst.repeat_selected_counts.get(&key).copied().unwrap_or(0)
        } else {
            inst.repeat_terminal_counts.get(&key).copied().unwrap_or(0)
        };
        if count >= node.repeat.max_count {
            return false;
        }
        let in_flight = inst.occurrences.values().filter(|o| o.repeat_key == key && !o.status.is_terminal()).count() as u32;
        if in_flight >= node.repeat.max_count {
            return false;
        }
        // AT-17: Cooldown checks tick difference; repeated calls at the same tick do not replenish capacity
        if node.repeat.cooldown_ticks > 0 {
            if let Some(&last) = inst.repeat_last_tick.get(&key) {
                if tick - last < node.repeat.cooldown_ticks {
                    return false;
                }
            }
        }
        true
    }

    /// Role resolution (spec 11.1, AT-10, AT-12): fixed, context and inherited roles resolve to who they name;
    /// a binding that still holds is kept (spec 11: stable within its scope); a dynamic or collective role is a
    /// choice. Its entity type's entities are enumerated in stable id order, each turned away with a reason code
    /// or kept as a candidate, and the candidates are put to the decision point, one place at a time, or taken in
    /// order with no point (the fixed-order default; rule 3; D5). Returns the bindings and, for each role that was
    /// a choice, what was offered and what was taken.
    fn resolve_roles(
        cfg: &DomainConfig,
        mut point: Option<&mut dyn DecisionPoint>,
        world: &dyn WorldView,
        graph: &GraphDef,
        inst: &GraphInstance,
        node: &NodeDef,
    ) -> Result<(BTreeMap<String, Vec<String>>, Vec<RoleChoice>, bool)> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut choices: Vec<RoleChoice> = Vec::new();
        let mut checks = 0usize;
        let mut search_complete = true;
        for role_id in &node.roles {
            let rdef = graph
                .roles
                .get(role_id)
                .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown role {role_id}")))?;
            // Distinctness (spec 11.1 step 5) holds both ways: the entities of every role this role must differ from,
            // or that must differ from it, as bound for this node or, if not yet, within its declared scope.
            let forbidden: BTreeSet<String> = graph
                .roles
                .values()
                .filter(|other| other.id != *role_id && (rdef.distinct_from.contains(&other.id) || other.distinct_from.contains(role_id)))
                .filter_map(|other| {
                    out.get(&other.id).or_else(|| match other.binding_scope {
                        BindingScope::Instance => inst.bindings.get(&other.id).map(|b| &b.entities),
                        BindingScope::Arc => inst.arc_bindings.get(&node.arc_id).and_then(|m| m.get(&other.id)).map(|b| &b.entities),
                        BindingScope::Occurrence => None,
                    })
                })
                .flatten()
                .cloned()
                .collect();
            let not_forbidden = |ents: Vec<String>| -> Result<Vec<String>> {
                match ents.iter().find(|e| forbidden.contains(*e)) {
                    Some(e) => Err(NexusError::new(ErrorCode::PreconditionFailed, format!("{}: role {role_id} would bind {e}, who fills a role it must be distinct from", reason::DISTINCT_FROM))),
                    None => Ok(ents),
                }
            };
            // A fixed, context, or inherited role checks entity type, required fact, availability, cardinality, and distinctness (spec 11, 11.1 step 4).
            let typed = |kind: &str, ent: &str| -> Result<()> {
                match wrong_entity_type(world, rdef, ent) {
                    Some(why) => Err(NexusError::new(ErrorCode::PreconditionFailed, format!("{kind} role {role_id} entity {ent} {why}"))),
                    None => Ok(()),
                }
            };
            let has_fact = |kind: &str, ent: &str| -> Result<()> {
                if let Some(fact) = &rdef.required_fact {
                    if world.observer_knows(ent, fact) != Some(true) {
                        return Err(NexusError::new(
                            ErrorCode::PreconditionFailed,
                            format!("{}: {kind} role {role_id} entity {ent} does not know required fact {fact}", reason::REQUIRED_FACT_NOT_KNOWN),
                        ));
                    }
                }
                Ok(())
            };
            // Reuse existing stable binding within its declared scope (spec 11: "Binding scopes are occurrence, arc,
            // and instance. A binding shall remain stable within its scope unless the replacement policy authorizes
            // a change") ONLY if it still satisfies cardinality, availability, entity_type, required_fact, and distinct_from.
            let scoped_existing = match rdef.binding_scope {
                BindingScope::Instance => inst.bindings.get(role_id),
                BindingScope::Arc => inst.arc_bindings.get(&node.arc_id).and_then(|m| m.get(role_id)),
                BindingScope::Occurrence => None,
            };
            if let Some(existing) = scoped_existing {
                let valid_existing = !existing.entities.is_empty()
                    && existing.entities.len() >= rdef.min_cardinality
                    && existing.entities.len() <= rdef.max_cardinality
                    && (!rdef.require_available || existing.entities.iter().all(|e| world.entity_available(e) == Some(true)))
                    && existing.entities.iter().all(|e| wrong_entity_type(world, rdef, e).is_none())
                    && rdef.required_fact.as_deref().map_or(true, |fact| existing.entities.iter().all(|e| world.observer_knows(e, fact) == Some(true)))
                    && existing.entities.iter().all(|e| !forbidden.contains(e));
                if valid_existing {
                    out.insert(role_id.clone(), existing.entities.clone());
                    continue;
                }
                if !existing.entities.is_empty() && !rdef.replacement_allowed {
                    return Err(NexusError::new(
                        ErrorCode::PreconditionFailed,
                        format!("role {role_id} is bound to {} and forbids replacement; the binding no longer holds", existing.entities.join("+")),
                    ));
                }
            }
            let assigned = match &rdef.mode {
                RoleMode::Fixed(ent) => {
                    if rdef.min_cardinality > 1 || rdef.max_cardinality < 1 {
                        return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("fixed role {role_id} cardinality {}..={} cannot bind one entity", rdef.min_cardinality, rdef.max_cardinality)));
                    }
                    if rdef.require_available && world.entity_available(ent) != Some(true) {
                        return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("fixed role {role_id} entity {ent} unavailable")));
                    }
                    typed("fixed", ent)?;
                    has_fact("fixed", ent)?;
                    not_forbidden(vec![ent.clone()])?
                }
                RoleMode::Context(key) => {
                    if rdef.min_cardinality > 1 || rdef.max_cardinality < 1 {
                        return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("context role {role_id} cardinality {}..={} cannot bind one entity", rdef.min_cardinality, rdef.max_cardinality)));
                    }
                    let ent = inst
                        .context
                        .get(key.as_str())
                        .and_then(Value::as_str)
                        .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("missing context key {key}")))?;
                    if rdef.require_available && world.entity_available(ent) != Some(true) {
                        return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("context role {role_id} entity {ent} unavailable")));
                    }
                    typed("context", ent)?;
                    has_fact("context", ent)?;
                    not_forbidden(vec![ent.to_string()])?
                }
                RoleMode::Inherited { from_node, role_id: src_role } => {
                    // The latest occurrence of the node: the one selected last (spec 10: "latest matching
                    // occurrence"), not the one whose id sorts last as text.
                    let prev = inst
                        .occurrences
                        .values()
                        .filter(|o| o.node_id == *from_node)
                        .max_by_key(|o| (o.selected_tick, id_number(&o.occurrence_id)))
                        .and_then(|o| o.bindings.get(src_role))
                        .cloned()
                        .ok_or_else(|| NexusError::new(ErrorCode::PreconditionFailed, format!("no prior binding for {from_node}.{src_role}")))?;
                    if prev.len() < rdef.min_cardinality || prev.len() > rdef.max_cardinality {
                        return Err(NexusError::new(
                            ErrorCode::PreconditionFailed,
                            format!("inherited role {role_id} cardinality {}..={} rejects {} inherited entities", rdef.min_cardinality, rdef.max_cardinality, prev.len()),
                        ));
                    }
                    if rdef.require_available {
                        if let Some(e) = prev.iter().find(|e| world.entity_available(e) != Some(true)) {
                            return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("inherited role {role_id} entity {e} unavailable")));
                        }
                    }
                    for e in &prev {
                        typed("inherited", e)?;
                        has_fact("inherited", e)?;
                    }
                    not_forbidden(prev)?
                }
                RoleMode::Dynamic | RoleMode::Collective => {
                    let mut cands = world.entities_of_type(&rdef.entity_type);
                    cands.sort(); // canonical ID order: the default order
                    let mut eligible = Vec::new();
                    let mut rejected: Vec<RejectedCandidate> = Vec::new();
                    let mut role_search_cut = false;
                    for c in cands {
                        checks += 1;
                        if checks > cfg.max_binding_search {
                            search_complete = false;
                            role_search_cut = true;
                            break;
                        }
                        let mut turned_away = None;
                        if forbidden.contains(&c) {
                            turned_away = Some(reason::DISTINCT_FROM);
                        } else if rdef.require_available {
                            turned_away = match world.entity_available(&c) {
                                Some(true) => None,
                                Some(false) => Some(reason::UNAVAILABLE),
                                None => Some(reason::AVAILABILITY_UNKNOWN),
                            };
                        }
                        if turned_away.is_none() {
                            if let Some(fact) = &rdef.required_fact {
                                if world.observer_knows(&c, fact) != Some(true) {
                                    turned_away = Some(reason::REQUIRED_FACT_NOT_KNOWN);
                                }
                            }
                        }
                        match turned_away {
                            Some(reason) => rejected.push(RejectedCandidate { entity_id: c, reason: reason.into() }),
                            None => eligible.push(c),
                        }
                    }
                    // Spec 11.1: "The scheduler may use a valid assignment from a partial search only when the graph
                    // explicitly permits it." Otherwise defer/refuse with BINDING_SEARCH_LIMIT.
                    if role_search_cut && (!graph.allow_partial_binding_search || eligible.len() < rdef.min_cardinality) {
                        return Err(NexusError::new(ErrorCode::WorkLimitReached, BINDING_SEARCH_LIMIT));
                    }
                    // One entity for each place of the role, from those still eligible, in id order.
                    let mut chosen: Vec<String> = Vec::new();
                    let mut declined = false;
                    while chosen.len() < rdef.max_cardinality {
                        let remaining: Vec<String> = eligible.iter().filter(|c| !chosen.contains(c)).cloned().collect();
                        if remaining.is_empty() {
                            break;
                        }
                        let taken = match point.as_deref_mut() {
                            None => Some(remaining[0].clone()),
                            Some(p) => {
                                let request = DecisionRequest::FillRole {
                                    instance_id: inst.instance_id.clone(),
                                    node_id: node.id.clone(),
                                    role_id: role_id.clone(),
                                    tick: world.tick(),
                                    candidates: remaining.clone(),
                                    rejected: rejected.clone(),
                                };
                                match p.decide(&request) {
                                    DecisionAnswer::Choose(i) => remaining.get(i).cloned(),
                                    DecisionAnswer::Decline => None,
                                }
                            }
                        };
                        match taken {
                            Some(c) => chosen.push(c),
                            None => {
                                declined = true;
                                break;
                            }
                        }
                    }
                    if chosen.len() < rdef.min_cardinality {
                        if role_search_cut {
                            return Err(NexusError::new(ErrorCode::WorkLimitReached, BINDING_SEARCH_LIMIT));
                        }
                        let why = if declined { "the decision point declined" } else { "insufficient candidates" };
                        return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("role {role_id} left unfilled: {why}")));
                    }
                    choices.push(RoleChoice {
                        role_id: role_id.clone(),
                        candidates: eligible,
                        rejected,
                        chosen: chosen.clone(),
                        source: if point.is_some() { source::HOST } else { source::FIXED_ORDER }.into(),
                    });
                    chosen
                }
            };
            out.insert(role_id.clone(), assigned);
        }
        Ok((out, choices, search_complete))
    }

    // ---------------------------------------------------------------- Introspection, Reachability & Counterfactuals

    /// Read-only pending outbox requests (spec 22).
    /// True when `req` belongs to a suspended graph instance whose effective suspension policy is `Hold`
    /// (spec 7.2: "Active requests shall follow their configured suspension policy").
    pub(crate) fn is_request_held_by_suspension(&self, req: &ExternalRequest) -> bool {
        let Some(inst) = self.instances.get(&req.instance_id) else {
            return false;
        };
        if inst.status != InstanceStatus::Suspended {
            return false;
        }
        let Some(graph) = self.content.graphs.get(&inst.graph_id) else {
            return false;
        };
        let pol = inst
            .occurrences
            .get(&req.occurrence_id)
            .and_then(|o| graph.nodes.get(&o.node_id))
            .and_then(|n| n.suspension_policy)
            .unwrap_or(graph.suspension_policy);
        pol == SuspensionPolicy::Hold
    }

    pub fn read_pending_requests(&self, adapter_filter: Option<&str>) -> Vec<ExternalRequest> {
        self.outbox
            .pending()
            .filter(|r| adapter_filter.map_or(true, |a| r.target_adapter == a))
            .cloned()
            .collect()
    }

    /// Read-only observer-scoped journal query (AT-31, AT-41).
    pub fn read_history(&self, after_seq: u64, limit: usize, observer: &Observer) -> Result<Vec<NarrativeEvent>> {
        if after_seq > self.next_event_seq - 1 {
            return Err(NexusError::new(ErrorCode::StaleCursor, "cursor beyond narrative journal head"));
        }
        Ok(self
            .journal
            .iter()
            .filter(|e| e.sequence > after_seq && observer.may_read(&e.visibility))
            .take(limit)
            .cloned()
            .collect())
    }

    /// Explains candidate eligibility without mutating state (spec 24.1, AT-41).
    /// Why a node of an instance is or is not a candidate at this frontier (spec 24.1), by the checks the scheduler
    /// makes and in its order: the repeat limit (`exhausted`), the dependency gates (`blocked`,
    /// `DEPENDENCY_BLOCKED`), the roles (`unavailable`), the eligibility (`blocked` or `unknown`, with the leaf
    /// trace), the hard constraints (`blocked`, with the constraint's reason code) and the exclusion keys
    /// (`deferred`, `EXCLUSION_RESERVED`, with the owners). A query: it changes nothing and puts no choice to the
    /// host (AT-41).
    pub fn explain_candidate(&self, instance_id: &str, node_id: &str, world: &dyn WorldView) -> Result<CandidateExplanation> {
        let before = (world.tick(), world.revision(), world.cursor());
        let explained = self.explain(instance_id, node_id, world);
        Self::world_unchanged(world, before, "explained a candidate")?;
        explained
    }

    fn explain(&self, instance_id: &str, node_id: &str, world: &dyn WorldView) -> Result<CandidateExplanation> {
        let inst = self.instances.get(instance_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown instance {instance_id}")))?;
        let graph = self.content.graphs.get(&inst.graph_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("archived or unknown graph {}", inst.graph_id)))?;
        let node = graph.nodes.get(node_id).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown node {node_id}")))?;
        let empty = |status, value, reason: &str| CandidateExplanation {
            instance_id: instance_id.into(),
            node_id: node_id.into(),
            status,
            eval: EvalResult { value, leaves: vec![] },
            reason: reason.into(),
            bindings: BTreeMap::new(),
            roles: Vec::new(),
            exclusion_owners: Vec::new(),
            search_complete: true,
        };
        if !self.repeat_allows(inst, node, None) {
            return Ok(empty(CandidateStatus::Exhausted, TriBool::False, "repeat limit or cooldown"));
        }
        // A dependency gate that is closed blocks the node whatever else holds; the explanation still shows who
        // would fill its roles and how its eligibility reads now.
        let mut dependency_blocked = !Self::requires_met(graph, &self.instances, inst, node_id, None);
        let blocked_by_dependency = || empty(CandidateStatus::Blocked, TriBool::False, "DEPENDENCY_BLOCKED");
        // A query puts no choice to the host (AT-41): it shows the alternatives and the fixed-order binding.
        let (bindings, roles, search_complete) = match Self::resolve_roles(&self.cfg, None, world, graph, inst, node) {
            Ok(b) => b,
            Err(_) if dependency_blocked => return Ok(blocked_by_dependency()),
            Err(e) if e.message == BINDING_SEARCH_LIMIT => return Ok(CandidateExplanation { search_complete: false, ..empty(CandidateStatus::Unknown, TriBool::Unknown, BINDING_SEARCH_LIMIT) }),
            Err(e) => return Ok(empty(CandidateStatus::Unavailable, TriBool::Unknown, &e.message)),
        };
        // The edges that read the occurrences bound as this one is can be read now the roles are bound.
        dependency_blocked |= !Self::requires_met(graph, &self.instances, inst, node_id, Some(&bindings));
        // A limit per binding is the limit of whoever would fill the role now.
        if !dependency_blocked && !self.repeat_allows(inst, node, Some(&bindings)) {
            return Ok(empty(CandidateStatus::Exhausted, TriBool::False, "repeat limit or cooldown"));
        }
        let eval = evaluate_cond(&node.eligibility, world, inst, &bindings, None);
        let mut status = match eval.value {
            TriBool::True => CandidateStatus::Eligible,
            TriBool::False => CandidateStatus::Blocked,
            TriBool::Unknown => CandidateStatus::Unknown,
        };
        let mut reason = "evaluated".to_string();
        let mut exclusion_owners = Vec::new();
        let suspended = inst.node_suspensions.get(node_id).filter(|t| !t.is_empty());
        let excluded = Self::excluded_by(graph, &self.instances, inst, node_id, Some(&bindings));
        if dependency_blocked {
            status = CandidateStatus::Blocked;
            reason = "DEPENDENCY_BLOCKED".to_string();
        } else if let Some(tokens) = suspended {
            status = CandidateStatus::Blocked;
            reason = format!("{SUSPENDED}: {}", tokens.iter().cloned().collect::<Vec<_>>().join(", "));
        } else if let Some(edge) = excluded {
            status = CandidateStatus::Blocked;
            reason = format!("{EXCLUDED_BY_EDGE}: {edge}");
        } else if status == CandidateStatus::Eligible {
            let forbidding = graph
                .constraints
                .iter()
                .filter(|c| c.hard && c.target_node.as_deref().map_or(true, |target| target == node_id))
                .find(|c| evaluate_cond(&c.condition, world, inst, &bindings, None).value == TriBool::True);
            if let Some(constraint) = forbidding {
                status = CandidateStatus::Blocked;
                reason = constraint.reason_code.clone();
            } else {
                exclusion_owners = Self::exclusion_keys_of(graph, instance_id, node, &bindings).into_iter().filter_map(|k| self.reservations.get(&k).map(|owner| (k.clone(), owner.clone()))).collect();
                if !exclusion_owners.is_empty() {
                    status = CandidateStatus::Deferred;
                    reason = EXCLUSION_RESERVED.to_string();
                }
            }
        }
        Ok(CandidateExplanation { instance_id: instance_id.into(), node_id: node_id.into(), status, eval, reason, bindings, roles, exclusion_owners, search_complete })
    }

    /// The dependency edges into the node, evaluated as conditions (spec 10; AT-08): every `requires` edge has its
    /// source resolved with the outcome the edge names, and every activation gate the node's `enables` edges name
    /// (an edge's token, or the node) has at least one of its edges' sources committed with the outcome it names.
    ///
    /// Which occurrences of a source an edge reads is the edge's own instance scope and binding correlation
    /// ([`Self::edge_sources`]); a `same_binding_key` edge is read once the target's roles are bound (`bindings`),
    /// and counts as met until then.
    fn requires_met(graph: &GraphDef, instances: &InstanceTable, inst: &GraphInstance, node_id: &str, bindings: Option<&BTreeMap<String, Vec<String>>>) -> bool {
        let achieved = |e: &EdgeDef, resolved_only: bool| match Self::edge_sources(graph, instances, inst, e, bindings) {
            None => true,
            Some(sources) => sources.iter().any(|o| {
                (if resolved_only { o.status == OccurrenceStatus::Resolved } else { o.status.is_terminal() && o.outcome_id.is_some() })
                    && e.source_outcome.as_ref().map_or(true, |so| o.outcome_id.as_deref() == Some(so.as_str()))
            }),
        };
        let requires = graph.edges.iter().filter(|e| e.target_node == node_id && e.kind == EdgeKind::Requires).all(|e| achieved(e, true));
        let mut gates: BTreeMap<&str, bool> = BTreeMap::new();
        for e in graph.edges.iter().filter(|e| e.target_node == node_id && e.kind == EdgeKind::Enables) {
            *gates.entry(e.token_or_target()).or_insert(false) |= achieved(e, false);
        }
        requires && gates.values().all(|open| *open)
    }

    /// The first `excludes` edge that keeps the node from an outcome now (spec 10: "Source and target cannot both
    /// achieve specified outcomes within the same scope"): one into the node whose source has achieved the outcome
    /// the edge names (any outcome, when it names none). While neither has, the edge's key keeps the two from running
    /// at once (`exclusion_keys_of`). Content that excludes both ways writes an edge each way.
    fn excluded_by<'g>(graph: &'g GraphDef, instances: &InstanceTable, inst: &GraphInstance, node_id: &str, bindings: Option<&BTreeMap<String, Vec<String>>>) -> Option<&'g str> {
        graph
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Excludes && e.target_node == node_id)
            .find(|e| {
                Self::edge_sources(graph, instances, inst, e, bindings).map_or(false, |sources| {
                    sources.iter().any(|o| o.status.is_terminal() && o.outcome_id.is_some() && e.source_outcome.as_ref().map_or(true, |out| o.outcome_id.as_ref() == Some(out)))
                })
            })
            .map(|e| e.id.as_str())
    }

    /// The instances an edge reads or acts on from `inst` (spec 10 "instance scope"; AT-42): the instance itself, or
    /// for a graph-scoped edge every instance of the graph definition.
    fn scope_instances<'a>(instances: &'a InstanceTable, inst: &'a GraphInstance, scope: EdgeScope) -> Vec<&'a GraphInstance> {
        match scope {
            EdgeScope::Instance => vec![inst],
            EdgeScope::Graph => instances.values().filter(|i| i.graph_id == inst.graph_id).collect(),
        }
    }

    /// The occurrences of an edge's source node that the edge reads for a target in `inst` bound as `bindings` (spec
    /// 10: "Use an explicit correlation rule for repeated nodes"), in selection order: all of them (`any`), the
    /// latest one that ended with an outcome (`latest`), those bound as the target is (`same_binding_key`), or the
    /// specified one (`occurrence`). `None` when the rule is the binding key and the target's roles are not bound yet.
    fn edge_sources<'a>(graph: &GraphDef, instances: &'a InstanceTable, inst: &'a GraphInstance, e: &EdgeDef, bindings: Option<&BTreeMap<String, Vec<String>>>) -> Option<Vec<&'a Occurrence>> {
        let mut all: Vec<&Occurrence> = Self::scope_instances(instances, inst, e.instance_scope).into_iter().flat_map(|i| i.occurrences.values()).filter(|o| o.node_id == e.source_node).collect();
        all.sort_by_key(|o| (o.selected_tick, id_number(&o.occurrence_id)));
        Some(match e.effective_correlation() {
            BindingCorrelation::Any => all,
            BindingCorrelation::Latest => all.into_iter().rfind(|o| o.status.is_terminal() && o.outcome_id.is_some()).into_iter().collect(),
            BindingCorrelation::SameBindingKey { .. } => {
                let bound = bindings?;
                let roles = e.key_roles(graph);
                all.into_iter().filter(|o| roles.iter().all(|r| o.bindings.get(r) == bound.get(r))).collect()
            }
            BindingCorrelation::Occurrence { ordinal } => all.get(*ordinal as usize - 1).copied().into_iter().collect(),
        })
    }

    /// The exclusion keys an occurrence of the node reserves (spec 10, 15.2 step 6): the node's own, and one for each
    /// `excludes` edge it is an end of, in the instance ("Reserve the exclusion key before execution").
    ///
    /// An edge's key is its own in the instance, or one for every instance of the graph when the edge is graph-scoped
    /// (`edge:graph:<graph>:<edge>`), and with the binding key as its correlation it names the entities bound to the
    /// key roles, so only occurrences bound alike exclude one another.
    fn exclusion_keys_of(graph: &GraphDef, inst_id: &str, node: &NodeDef, bindings: &BTreeMap<String, Vec<String>>) -> Vec<String> {
        let mut keys = node.exclusion_keys.clone();
        for e in graph.edges.iter().filter(|e| e.kind == EdgeKind::Excludes && (e.source_node == node.id || e.target_node == node.id)) {
            let mut key = match e.instance_scope {
                EdgeScope::Instance => format!("edge:{inst_id}:{}", e.id),
                EdgeScope::Graph => format!("edge:graph:{}:{}", graph.id, e.id),
            };
            for role in e.key_roles(graph) {
                key.push_str(&format!("|{role}={}", bindings.get(&role).map(|ents| ents.join("+")).unwrap_or_default()));
            }
            keys.push(key);
        }
        keys
    }

    /// The policy a journal record about this work is written under (AT-31): the first restricted one of the
    /// occurrence it names, the source occurrence or the obligation's opening occurrence its payload names, and its
    /// node; public when all are.
    pub(crate) fn node_visibility<'a>(&'a self, inst_id: &str, node_id: &str) -> &'a str {
        self.instances
            .get(inst_id)
            .and_then(|i| self.content.graphs.get(&i.graph_id))
            .and_then(|g| g.nodes.get(node_id))
            .map(|n| n.visibility_policy.as_str())
            .unwrap_or(PUBLIC_POLICY)
    }

    fn graph_visible_to(graph: &GraphDef, observer: &Observer) -> bool {
        observer.unrestricted || graph.nodes.is_empty() || graph.nodes.values().any(|n| observer.may_read(&n.visibility_policy))
    }

    fn graph_event_visibility(graph: &GraphDef) -> String {
        if !graph.nodes.is_empty() && graph.nodes.values().all(|n| n.visibility_policy != PUBLIC_POLICY) {
            graph.nodes.values().next().map(|n| n.visibility_policy.clone()).unwrap_or_else(|| PUBLIC_POLICY.into())
        } else {
            PUBLIC_POLICY.into()
        }
    }

    fn role_visible_to(graph: &GraphDef, role_id: &str, observer: &Observer) -> bool {
        if observer.unrestricted {
            return true;
        }
        let referencing: Vec<&NodeDef> = graph.nodes.values().filter(|n| n.roles.iter().any(|r| r == role_id)).collect();
        if referencing.is_empty() {
            Self::graph_visible_to(graph, observer)
        } else {
            referencing.iter().any(|n| observer.may_read(&n.visibility_policy))
        }
    }

    fn role_event_visibility(&self, inst_id: &str, role_id: &str) -> String {
        let Some(graph) = self.instances.get(inst_id).and_then(|i| self.content.graphs.get(&i.graph_id)) else {
            return PUBLIC_POLICY.into();
        };
        let referencing: Vec<&NodeDef> = graph.nodes.values().filter(|n| n.roles.iter().any(|r| r == role_id)).collect();
        if !referencing.is_empty() && referencing.iter().all(|n| n.visibility_policy != PUBLIC_POLICY) {
            referencing[0].visibility_policy.clone()
        } else if referencing.is_empty() {
            Self::graph_event_visibility(graph)
        } else {
            PUBLIC_POLICY.into()
        }
    }

    fn filter_context(graph: &GraphDef, ctx: &BTreeMap<nexus::Text, Value>, observer: &Observer) -> BTreeMap<nexus::Text, Value> {
        if observer.unrestricted || graph.nodes.values().all(|n| observer.may_read(&n.visibility_policy)) {
            return ctx.clone();
        }
        let allowed_keys: BTreeSet<&str> = graph
            .roles
            .values()
            .filter(|r| Self::role_visible_to(graph, &r.id, observer))
            .filter_map(|r| match &r.mode {
                RoleMode::Context(k) => Some(k.as_str()),
                _ => None,
            })
            .collect();
        ctx.iter().filter(|(k, _)| allowed_keys.contains(k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    fn occurrence_visible_to(&self, occ_id: &str, observer: &Observer) -> bool {
        self.instances.values().filter_map(|i| i.occurrences.get(occ_id)).any(|o| observer.may_read(&o.visibility_policy))
    }

    /// How many events one page of the world's journal holds (spec 28).
    pub fn event_page_size(&self) -> usize {
        self.cfg.limits.event_page_size.max(1)
    }

    /// The occurrences in flight domain-wide.
    fn active_occurrences(&mut self) -> usize {
        self.instances.counts().1
    }

    /// Applies the retention limits after a committed change (spec 23: "Record truncation when a diagnostic budget
    /// limits alternatives"; spec 28: "retained trace size"): the oldest selection explanations and activation
    /// decisions past the limit are expired, and what was expired is counted so it is reported, never fabricated.
    fn compact_traces(&mut self) {
        let l = &self.cfg.limits;
        if l.max_selection_traces > 0 && self.selection_traces.len() > l.max_selection_traces {
            // The traces are kept in age order, so the oldest drop out first with no sort of the keys.
            self.expired.selection_traces_expired += self.selection_traces.expire(l.max_selection_traces) as u64;
        }
        if l.max_activation_trace > 0 && self.activation_trace.len() > l.max_activation_trace {
            let drop_n = self.activation_trace.len() - l.max_activation_trace;
            self.expired.activation_decisions_expired += drop_n as u64;
            let kept = self.activation_trace.split_off(drop_n);
            let mut whole = std::mem::replace(&mut self.activation_trace, kept);
            if let Some(logs) = self.unshortened.as_mut().filter(|logs| logs.activation_trace.is_none()) {
                whole.extend(self.activation_trace.iter().cloned());
                logs.activation_trace = Some(whole);
            }
        }
        self.compact_journal();
        self.compact_consumed_event_records();
    }

    /// Compacts the oldest journal events past `max_journal_events` into one `diagnostic.journal_compacted` record
    /// that stands where they were: the retained tail's causal references into the compacted range resolve to it
    /// (spec 23: "Preserve event IDs"; spec 27.1). The record carries the count and the last sequence compacted, so
    /// what was dropped is reported and nothing is invented in its place.
    fn compact_journal(&mut self) {
        let max = self.cfg.limits.max_journal_events;
        if max < 2 || self.journal.len() <= max {
            return;
        }
        let kept_n = max - 1; // the summary record takes one of the limit's places
        let drop_end = self.journal.len() - kept_n;
        let prev_compacted = self.journal.first().and_then(|e| (e.event_type == JournalEventType::JournalCompacted.as_str()).then(|| e.payload.get("events_compacted").and_then(Value::as_int).unwrap_or(0) as u64));
        let newly_compacted = if prev_compacted.is_some() { (drop_end - 1) as u64 } else { drop_end as u64 };
        let total_compacted = prev_compacted.unwrap_or(0) + newly_compacted;
        let compacted_through = self.journal[drop_end - 1].sequence;
        let summary_seq = self.journal[0].sequence;
        let mut kept: Vec<NarrativeEvent> = self.journal[drop_end..].to_vec();
        // Spec 23: "Preserve event IDs": retained events keep their original sequence and event_id; only causal
        // references pointing into the compacted range are redirected to the summary record that replaces it.
        for e in kept.iter_mut() {
            for c in e.cause_event_refs.iter_mut() {
                if let Some(n) = c.strip_prefix("cng:event:").and_then(|x| x.parse::<u64>().ok()) {
                    if n <= compacted_through {
                        *c = format!("cng:event:{summary_seq}");
                    }
                }
            }
            e.cause_event_refs.sort();
            e.cause_event_refs.dedup();
        }
        let summary = NarrativeEvent {
            event_id: format!("cng:event:{summary_seq}"),
            sequence: summary_seq,
            tick: self.journal[0].tick,
            event_type: JournalEventType::JournalCompacted.as_str().into(),
            instance_id: self.cfg.domain_id.clone(),
            node_id: None,
            occurrence_id: None,
            payload: Value::map([("events_compacted", (total_compacted as i64).into()), ("through_sequence", (compacted_through as i64).into())]),
            cause_event_refs: Vec::new(),
            visibility: PUBLIC_POLICY.into(),
        };
        let mut journal = Vec::with_capacity(max);
        journal.push(summary);
        journal.extend(kept);
        let whole = std::mem::replace(&mut self.journal, journal);
        if let Some(logs) = &mut self.unshortened {
            logs.journal.get_or_insert(whole);
        }
        self.expired.journal_events_compacted += newly_compacted;
    }

    /// Compacts the full records of taken (consumed) events an instance keeps past `max_consumed_event_records`:
    /// the ids stay recorded under their consumption scopes, which are the causal references (spec 9.3), and the
    /// occurrences they caused are kept with their causes.
    fn compact_consumed_event_records(&mut self) {
        let max = self.cfg.limits.max_consumed_event_records;
        if max == 0 {
            return;
        }
        // Only an instance that holds more records than that can have records to let go.
        let full: Vec<String> = self.instances.values().filter(|i| i.matched_events.len() > max).map(|i| i.instance_id.clone()).collect();
        for iid in full {
            let Some(inst) = self.instances.get_mut(&iid) else { continue };
            let taken: BTreeSet<String> = inst.consumed_events.values().flatten().cloned().collect();
            let mut by_seq: Vec<(u64, String)> = inst
                .matched_events
                .iter()
                .filter(|m| taken.contains(&m.event_id))
                .map(|m| (m.sequence, m.event_id.clone()))
                .collect();
            if by_seq.len() > max {
                by_seq.sort();
                let drop_n = by_seq.len() - max;
                let to_drop: BTreeSet<String> = by_seq.into_iter().take(drop_n).map(|(_, id)| id).collect();
                inst.matched_events.retain(|m| !to_drop.contains(&m.event_id));
                self.expired.consumed_event_records_expired += drop_n as u64;
            }
        }
    }

    /// What retention has expired or compacted so far (spec 28: expired detail is reported, not fabricated).
    pub fn expired_detail_report(&self) -> Value {
        Value::map([
            ("selection_traces_expired", (self.expired.selection_traces_expired as i64).into()),
            ("activation_decisions_expired", (self.expired.activation_decisions_expired as i64).into()),
            ("journal_events_compacted", (self.expired.journal_events_compacted as i64).into()),
            ("consumed_event_records_expired", (self.expired.consumed_event_records_expired as i64).into()),
        ])
    }

    /// The occurrences whose selection explanation is still retained, oldest first.
    pub fn retained_selection_trace_ids(&self) -> Vec<String> {
        self.selection_traces.age_order_ids()
    }

    /// How many selection explanations are retained.
    pub fn retained_selection_trace_count(&self) -> usize {
        self.selection_traces.len()
    }

    fn visibility_of(&self, instance_id: &str, node_id: Option<&str>, occurrence_id: Option<&str>, payload: &Value) -> String {
        let Some(inst) = self.instances.get(instance_id) else { return PUBLIC_POLICY.into() };
        let of_occ = |o: &str| inst.occurrences.get(o).map(|o| o.visibility_policy.clone());
        let named = |k: &str| payload.get(k).and_then(Value::as_str);
        let candidates = [
            occurrence_id.and_then(of_occ),
            named("source_occurrence_id").and_then(of_occ),
            named("obligation_id").and_then(|ob| inst.obligations.get(ob)).and_then(|ob| of_occ(&ob.opening_occurrence_id)),
            node_id.and_then(|n| self.content.graphs.get(&inst.graph_id)?.nodes.get(n)).map(|n| n.visibility_policy.clone()),
            named("role").map(|r| self.role_event_visibility(instance_id, r)),
            named("request_id")
                .and_then(|rid| self.outbox.get(rid))
                .and_then(|req| req.binding_references.first())
                .map(|b| self.role_event_visibility(instance_id, &b.role_id)),
        ];
        candidates.into_iter().flatten().find(|v| v != PUBLIC_POLICY).unwrap_or_else(|| PUBLIC_POLICY.into())
    }

    /// What an observer may see of the domain (spec 8 "visibility_policy | Observer and audience access controls";
    /// AT-31): each visible instance with the occurrences of nodes whose visibility the observer may read, the
    /// bindings, context keys, requests, reservations, obligations, assertions and disclosures that came of them,
    /// and nothing of the rest; hidden-only instances are omitted completely; no internal counters, receipts or
    /// copies of world events (the world answers for those under its own policy).
    pub fn observer_view(&self, observer: &Observer) -> Value {
        let journal_visibility: BTreeMap<&str, &str> = self
            .journal
            .iter()
            .filter(|e| matches!(e.event_type.as_str(), "assertion.established" | "assertion.reinterpreted"))
            .filter_map(|e| e.payload.get("assertion_id").and_then(Value::as_str).map(|a| (a, e.visibility.as_str())))
            .collect();
        let mut visible_occurrences = BTreeSet::new();
        let mut instances = BTreeMap::new();
        for (iid, inst) in &self.instances {
            let graph = self.content.graphs.get(&inst.graph_id);
            if !observer.unrestricted && graph.map_or(false, |g| !Self::graph_visible_to(g, observer)) {
                continue;
            }
            let occurrences: Vec<&Occurrence> = inst.occurrences.values().filter(|o| observer.may_read(&o.visibility_policy)).collect();
            visible_occurrences.extend(occurrences.iter().map(|o| o.occurrence_id.clone()));
            let hidden_roles: BTreeSet<&String> = inst.occurrences.values().filter(|o| !observer.may_read(&o.visibility_policy)).flat_map(|o| o.bindings.keys()).collect();
            let shown_roles: BTreeSet<&String> = occurrences.iter().flat_map(|o| o.bindings.keys()).collect();
            let bindings = inst
                .bindings
                .iter()
                .filter(|(r, _)| graph.map_or(true, |g| Self::role_visible_to(g, r, observer)) && (!hidden_roles.contains(r) || shown_roles.contains(r)))
                .map(|(r, b)| (r.into(), b.to_value()))
                .collect();
            let context = graph.map(|g| Self::filter_context(g, &inst.context, observer)).unwrap_or_default();
            let shown = |o: &str| occurrences.iter().any(|x| x.occurrence_id == o);
            let obligations = inst.obligations.values().filter(|ob| shown(&ob.opening_occurrence_id)).map(|ob| ob.to_value()).collect();
            let assertions = inst
                .assertions
                .values()
                .filter(|a| journal_visibility.get(a.assertion_id.as_str()).map_or(false, |v| observer.may_read(v)))
                .map(|a| a.to_value())
                .collect();
            let disclosures = inst.disclosures.iter().filter(|d| self.outbox.get(&d.request_id).map_or(false, |r| shown(&r.occurrence_id))).map(|d| d.to_value()).collect();
            instances.insert(
                iid.into(),
                Value::map([
                    ("id", iid.as_str().into()),
                    ("graph_id", inst.graph_id.as_str().into()),
                    ("status", inst.status.as_str().into()),
                    ("context", Value::Map(context.into())),
                    ("bindings", Value::Map(bindings)),
                    ("occurrences", Value::List(occurrences.iter().map(|o| o.to_value()).collect())),
                    ("obligations", Value::List(obligations)),
                    ("assertions", Value::List(assertions)),
                    ("disclosures", Value::List(disclosures)),
                ]),
            );
        }
        let outbox = self.outbox.iter().filter(|(_, r)| visible_occurrences.contains(&r.occurrence_id)).map(|(id, r)| (id.into(), r.to_value())).collect();
        let reservations = self.reservations.iter().filter(|(_, o)| visible_occurrences.contains(*o)).map(|(k, o)| (k.into(), o.as_str().into())).collect();
        Value::map([
            ("domain_id", self.cfg.domain_id.as_str().into()),
            ("world_id", self.cfg.world_id.as_str().into()),
            ("tick", self.tick.into()),
            ("revision", (self.revision as i64).into()),
            ("observer", observer.id.as_str().into()),
            ("instances", Value::Map(instances.into())),
            ("outbox", Value::Map(outbox)),
            ("reservations", Value::Map(reservations)),
        ])
    }

    pub fn explain_selection(&self, occurrence_id: &str) -> Option<&SelectionExplanation> {
        self.selection_traces.get(occurrence_id)
    }

    /// The selection trace of an occurrence that was selected, as `explain_selection`, but saying when the trace
    /// has been expired by the retained-trace limit rather than silently answering none: `STALE_CURSOR` naming the
    /// expiry (spec 23: "Record truncation when a diagnostic budget limits alternatives"; spec 28).
    pub fn explain_selection_reported(&self, occurrence_id: &str) -> Result<&SelectionExplanation> {
        let selected = self.journal.iter().any(|e| e.event_type == "node.selected" && e.occurrence_id.as_deref() == Some(occurrence_id));
        match self.selection_traces.get(occurrence_id) {
            Some(t) => Ok(t),
            None if selected && self.expired.selection_traces_expired > 0 => Err(NexusError::new(
                ErrorCode::StaleCursor,
                format!("the selection trace of occurrence {occurrence_id} has expired: the retained-trace limit dropped it ({} expired so far)", self.expired.selection_traces_expired),
            )),
            None => Err(NexusError::new(ErrorCode::UnknownReference, format!("no selection trace of occurrence {occurrence_id}"))),
        }
    }

    /// The selection trace, filtered for `observer`: none for an occurrence of a node whose visibility the observer
    /// may not read, and with restricted peer nodes filtered from `ranking`, `deferred_reasons`, and `budgets`
    /// (spec 18, 24.2; AT-31).
    pub fn explain_selection_as(&self, occurrence_id: &str, observer: &Observer) -> Option<SelectionExplanation> {
        if !self.occurrence_visible_to(occurrence_id, observer) {
            return None;
        }
        let mut trace = self.selection_traces.get(occurrence_id)?.clone();
        if !observer.unrestricted {
            trace.ranking.retain(|c| observer.may_read(self.node_visibility(&c.instance_id, &c.node_id)));
            trace.alternatives_evaluated = trace.ranking.len();
            trace.deferred_reasons.retain(|(nid, _)| {
                let mut found = false;
                for g in self.content.graphs.values() {
                    if let Some(n) = g.nodes.get(nid) {
                        found = true;
                        if !observer.may_read(&n.visibility_policy) {
                            return false;
                        }
                    }
                }
                found
            });
            trace.budgets.retain(|(acct, _, _)| {
                let Some((_, scope_key)) = acct.split_once('|') else { return true };
                if let Some(g) = self.content.graphs.get(scope_key) {
                    return Self::graph_visible_to(g, observer);
                }
                if let Some(inst) = self.instances.get(scope_key) {
                    if let Some(g) = self.content.graphs.get(&inst.graph_id) {
                        return Self::graph_visible_to(g, observer);
                    }
                }
                true
            });
        }
        Some(trace)
    }

    /// The candidate explanation, filtered and redacted for `observer` (spec 18, 24.1; AT-31): refused as
    /// `NOT_AUTHORISED` without leaking policy names for a node whose visibility the observer may not read, and
    /// redacting secret exclusion owners, hidden-node/obligation/assertion leaf traces, and restricted exclusion edges.
    pub fn explain_candidate_as(&self, instance_id: &str, node_id: &str, world: &dyn WorldView, observer: &Observer) -> Result<CandidateExplanation> {
        let graph = self.instances.get(instance_id).and_then(|i| self.content.graphs.get(&i.graph_id));
        let visibility = graph.and_then(|g| g.nodes.get(node_id)).map(|n| n.visibility_policy.as_str());
        if visibility.map_or(false, |v| !observer.may_read(v)) {
            return Err(NexusError::new(
                ErrorCode::NotAuthorised,
                format!("observer {} is not authorised to inspect this candidate", observer.id),
            ));
        }
        let mut ex = self.explain_candidate(instance_id, node_id, world)?;
        if !observer.unrestricted {
            if let Some(g) = graph {
                // Redact secret exclusion owners (and edge keys tied to hidden nodes).
                for (key, owner) in &mut ex.exclusion_owners {
                    let owner_visible = self.occurrence_visible_to(owner, observer);
                    if !owner_visible {
                        *owner = "<redacted>".into();
                        if let Some(rest) = key.strip_prefix(&format!("edge:{instance_id}:")) {
                            if g.edges.iter().any(|e| {
                                e.id == rest
                                    && (!g.nodes.get(&e.source_node).map_or(true, |n| observer.may_read(&n.visibility_policy))
                                        || !g.nodes.get(&e.target_node).map_or(true, |n| observer.may_read(&n.visibility_policy)))
                            }) {
                                *key = "<redacted>".into();
                            }
                        }
                    }
                }
                // Redact exclusion edge reason if source node is hidden.
                if let Some(edge_id) = ex.reason.strip_prefix(&format!("{EXCLUDED_BY_EDGE}: ")) {
                    if let Some(e) = g.edges.iter().find(|e| e.id == edge_id) {
                        if !g.nodes.get(&e.source_node).map_or(true, |n| observer.may_read(&n.visibility_policy)) {
                            ex.reason = format!("{EXCLUDED_BY_EDGE}: <redacted>");
                        }
                    }
                }
                // Redact leaf traces referencing restricted nodes, obligations, assertions, or roles.
                let secret_assertions: BTreeSet<&str> = self
                    .journal
                    .iter()
                    .filter(|e| matches!(e.event_type.as_str(), "assertion.established" | "assertion.reinterpreted") && !observer.may_read(&e.visibility))
                    .filter_map(|e| e.payload.get("proposition").and_then(Value::as_str))
                    .collect();
                let public_assertions: BTreeSet<&str> = self
                    .journal
                    .iter()
                    .filter(|e| matches!(e.event_type.as_str(), "assertion.established" | "assertion.reinterpreted") && observer.may_read(&e.visibility))
                    .filter_map(|e| e.payload.get("proposition").and_then(Value::as_str))
                    .collect();
                for leaf in &mut ex.eval.leaves {
                    let mut restricted = false;
                    if let Some(inner) = leaf.predicate.strip_prefix("outcome(").and_then(|s| s.strip_suffix(')')) {
                        if let Some((nid, _)) = inner.split_once("==") {
                            if g.nodes.get(nid).map_or(false, |n| !observer.may_read(&n.visibility_policy)) {
                                restricted = true;
                            }
                        }
                    } else if let Some(inner) = leaf
                        .predicate
                        .strip_prefix("obligation(")
                        .or_else(|| leaf.predicate.strip_prefix("latest_obligation("))
                        .and_then(|s| s.strip_suffix(')'))
                    {
                        if let Some((oid, _)) = inner.split_once("==") {
                            if let Some(odef) = g.obligations.get(oid) {
                                if g.nodes.get(&odef.open_on).map_or(false, |n| !observer.may_read(&n.visibility_policy)) {
                                    restricted = true;
                                }
                            }
                        }
                    } else if let Some(prop) = leaf.predicate.strip_prefix("assertion(").and_then(|s| s.strip_suffix(')')) {
                        if secret_assertions.contains(prop) && !public_assertions.contains(prop) {
                            restricted = true;
                        }
                    }
                    // Also check if any restricted role appears in the leaf predicate.
                    if !restricted {
                        for r in g.roles.keys() {
                            if !Self::role_visible_to(g, r, observer) && leaf.predicate.contains(r.as_str()) {
                                restricted = true;
                                break;
                            }
                        }
                    }
                    if restricted {
                        leaf.predicate = "<redacted>".into();
                        leaf.reason = "restricted".into();
                    }
                }
            }
        }
        Ok(ex)
    }

    pub fn activation_trace(&self) -> &[ActivationDecision] {
        &self.activation_trace
    }

    pub fn explain_activation(&self, graph_id: &str) -> Vec<&ActivationDecision> {
        self.activation_trace.iter().filter(|d| d.graph_id == graph_id).collect()
    }

    /// Observer-scoped activation trace (spec 18, 24; AT-31): hides decisions for graphs with no nodes readable by
    /// `observer`, filters hidden context keys, and redacts role-constraint reasons referencing restricted roles.
    pub fn activation_trace_as(&self, observer: &Observer) -> Vec<ActivationDecision> {
        if observer.unrestricted {
            return self.activation_trace.clone();
        }
        let mut out = Vec::new();
        for d in &self.activation_trace {
            let Some(g) = self.content.graphs.get(&d.graph_id) else { continue };
            if !Self::graph_visible_to(g, observer) {
                continue;
            }
            let mut copy = d.clone();
            let filtered_ctx = Self::filter_context(g, &copy.context, observer);
            if filtered_ctx.len() != copy.context.len() {
                // Redact dedup_key if any context key was hidden.
                if let Some(trig) = g.activation_triggers.iter().find(|t| t.id == copy.trigger_id) {
                    if trig.dedup_key.iter().any(|k| !filtered_ctx.contains_key(k.as_str())) {
                        copy.dedup_key = "<redacted>".into();
                    }
                }
                copy.context = filtered_ctx;
            }
            if copy.reason.starts_with("ROLE_CONSTRAINT:") {
                if g.roles.keys().any(|r| !Self::role_visible_to(g, r, observer) && copy.reason.contains(r.as_str())) {
                    copy.reason = "ROLE_CONSTRAINT: <redacted>".into();
                }
            }
            out.push(copy);
        }
        out
    }

    /// Observer-scoped activation decisions for one graph (AT-31).
    pub fn explain_activation_as(&self, graph_id: &str, observer: &Observer) -> Vec<ActivationDecision> {
        self.activation_trace_as(observer).into_iter().filter(|d| d.graph_id == graph_id).collect()
    }

    /// Evaluates the declared graph triggers against this epoch's committed events, the activations an earlier
    /// epoch's budget refused, and the world conditions (spec 7.2, 9.3, 12.1). Returns whether activations are
    /// left pending for want of budget.
    fn evaluate_graph_triggers(
        &mut self,
        world: &dyn WorldView,
        world_events: &[nexus::Event],
        max_activations: usize,
    ) -> Result<bool> {
        // Collect candidate trigger firings across all graphs in deterministic order:
        // descending priority, then graph_id, trigger_id, event sequence. The last element says the firing was
        // refused for budget before and has its decision in the trace.
        let mut candidates: Vec<(i64, String, String, u64, Option<nexus::Event>, bool)> = Vec::new();
        for (gid, tid, ev) in std::mem::take(&mut self.trigger_backlog) {
            let priority = self.content.graphs.get(&gid).and_then(|g| g.activation_triggers.iter().find(|t| t.id == tid)).map_or(0, |t| t.priority);
            candidates.push((priority, gid, tid, ev.sequence, Some(ev), true));
        }
        if self.cfg.indexed_routing {
            // The triggers on each event's type, from the index; the order below does not depend on how they were found.
            for ev in world_events {
                let on_type = self.instances.names.find(&ev.event_type).and_then(|event| self.instances.compiled.triggers_by_type.get(&event));
                for (priority, gid, tid) in on_type.into_iter().flatten() {
                    candidates.push((*priority, gid.clone(), tid.clone(), ev.sequence, Some(ev.clone()), false));
                }
            }
            for (priority, gid, tid) in &self.instances.compiled.condition_triggers {
                candidates.push((*priority, gid.clone(), tid.clone(), 0, None, false));
            }
        } else {
            for (gid, g) in &self.content.graphs {
                for trig in &g.activation_triggers {
                    match &trig.event_type {
                        Some(et) => {
                            for ev in world_events {
                                if ev.event_type == *et {
                                    candidates.push((trig.priority, gid.clone(), trig.id.clone(), ev.sequence, Some(ev.clone()), false));
                                }
                            }
                        }
                        None => {
                            candidates.push((trig.priority, gid.clone(), trig.id.clone(), 0, None, false));
                        }
                    }
                }
            }
        }
        if candidates.is_empty() {
            return Ok(false);
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));

        let mut activated_this_epoch = 0usize;
        let mut pending = false;
        let compiled = self.instances.compiled.clone();
        let content = self.content.clone();
        for (_, gid, tid, _, ev_opt, refused_before) in candidates {
            let graph = &content.graphs[&gid];
            let Some(gid_label) = self.instances.names.find(&gid) else { continue };
            let Some(tid_label) = self.instances.names.find(&tid) else { continue };
            let Some((trigger, condition)) = compiled.graph(compiled.graph_row(gid_label)).and_then(|g| g.triggers.get(&tid_label)) else { continue };
            let trig = &graph.activation_triggers[*trigger];
            let ev_id = ev_opt.as_ref().map(|e| e.event_id.clone());
            // The decisions of this firing are recorded through `decide`. A trigger on a world condition alone is
            // looked at in every epoch: its decision is recorded when it differs from its last one, and a decision
            // made on a true condition stands for as long as the condition stays true.
            let condition_key = ev_opt.is_none().then(|| format!("{gid}|{tid}"));

            // Extract context bindings from the triggering event.
            let mut context: BTreeMap<nexus::Text, Value> = BTreeMap::new();
            if let Some(ev) = &ev_opt {
                for (ctx_key, src) in &trig.context_map {
                    let val = match src.as_str() {
                        "$subject" => ev.subject_ids.first().map(|s| Value::from(s.as_str())),
                        "$actor" => ev.actor_id.as_deref().map(Value::from),
                        "$event_id" => Some(Value::from(ev.event_id.as_str())),
                        field => ev.payload.get(field).cloned(),
                    };
                    if let Some(v) = val {
                        context.insert(ctx_key.into(), v);
                    }
                }
            }

            let dedup_suffix = trig
                .dedup_key
                .iter()
                .map(|k| {
                    let v = context.get(k.as_str()).map(|v| match v {
                        Value::Str(s) => s.to_string(),
                        other => json::hash(other),
                    }).unwrap_or_default();
                    format!("{k}={v}")
                })
                .collect::<Vec<_>>()
                .join("|");
            let repeat_key = format!("{gid}|{tid}|{dedup_suffix}");

            // The gates, in order; the first that refuses gives the reason.
            let mut refusal: Option<String> = None;

            // 1. Event-id deduplication: an event that started an instance for this trigger starts no other.
            if let Some(eid) = &ev_id {
                if self.trigger_dedup_events.contains(&format!("{gid}|{tid}|{eid}")) {
                    refusal = Some("DUPLICATE_EVENT".into());
                }
            }

            // 2. Eligibility condition.
            if refusal.is_none() {
                if let Some(program) = condition {
                    let names = &mut self.instances.names;
                    let inst = crate::table::InstanceRow::new(Label::NONE, gid_label, &context, names, &compiled);
                    let mut bindings = Bound::new();
                    for (rid, def) in &graph.roles {
                        if let RoleMode::Context(key) = &def.mode {
                            if let Some(entity) = context.get(key.as_str()).and_then(Value::as_str) {
                                bindings.insert(names.intern(rid), vec![names.intern(entity)]);
                            }
                        }
                    }
                    let (value, _) = EvalCx { world, names, inst: &inst, bindings: &bindings, request_status: None }.run(program);
                    if value != TriBool::True {
                        refusal = Some(format!("ELIGIBILITY_{}", value.as_str().to_uppercase()));
                    }
                }
            }
            // A trigger on a condition alone, whose condition is true and whose last decision was made on its being
            // true: the condition has not changed, and there is nothing to decide.
            if let Some(key) = &condition_key {
                let acted = self.trigger_condition_last.get(key).map_or(false, |last| !last.starts_with("ELIGIBILITY_") && last != "BUDGET_EXHAUSTED");
                if refusal.is_none() && acted {
                    continue;
                }
            }

            // 3. Context role constraints (availability, required_fact, distinct_from).
            if refusal.is_none() {
                let mut ctx_bound: BTreeMap<String, String> = BTreeMap::new();
                for (rid, rdef) in &graph.roles {
                    if let RoleMode::Context(ckey) = &rdef.mode {
                        let Some(ent) = context.get(ckey.as_str()).and_then(Value::as_str) else {
                            refusal = Some(format!("ROLE_CONSTRAINT: missing context key {ckey} for role {rid}"));
                            break;
                        };
                        if rdef.require_available && world.entity_available(ent) != Some(true) {
                            refusal = Some(format!("ROLE_CONSTRAINT: context role {rid} entity {ent} unavailable"));
                            break;
                        }
                        if let Some(why) = wrong_entity_type(world, rdef, ent) {
                            refusal = Some(format!("ROLE_CONSTRAINT: context role {rid} entity {ent} {why}"));
                            break;
                        }
                        if let Some(fact) = &rdef.required_fact {
                            if world.observer_knows(ent, fact) != Some(true) {
                                refusal = Some(format!("ROLE_CONSTRAINT: context role {rid} entity {ent} lacks fact {fact}"));
                                break;
                            }
                        }
                        ctx_bound.insert(rid.clone(), ent.to_string());
                    }
                }
                if refusal.is_none() {
                    'distinct: for (rid, rdef) in &graph.roles {
                        if let Some(ent) = ctx_bound.get(rid) {
                            for other in &rdef.distinct_from {
                                if ctx_bound.get(other).map(String::as_str) == Some(ent.as_str()) {
                                    refusal = Some(format!("ROLE_CONSTRAINT: role {rid} must be distinct from {other}"));
                                    break 'distinct;
                                }
                            }
                        }
                    }
                }
            }

            // 4. Repeat policy (max_instances).
            if refusal.is_none() {
                let count = self.trigger_counts.get(&repeat_key).copied().unwrap_or(0);
                if trig.max_instances.map_or(false, |max_i| count >= max_i) {
                    refusal = Some("TRIGGER_REPEAT_EXHAUSTED".into());
                }
            }

            // 5. Cooldown policy.
            if refusal.is_none() && trig.cooldown_ticks > 0 {
                if let Some(&last) = self.trigger_last_tick.get(&repeat_key) {
                    if self.tick - last < trig.cooldown_ticks {
                        refusal = Some("TRIGGER_COOLDOWN".into());
                    }
                }
            }

            // 6. Epoch budget. An activation it refuses is pending work (spec 19.2): the firing of an event is
            // kept for a later epoch; a condition is looked at again in the next.
            if refusal.is_none() && activated_this_epoch >= max_activations {
                refusal = Some("BUDGET_EXHAUSTED".into());
                pending = true;
                if let Some(ev) = &ev_opt {
                    self.trigger_backlog.push((gid.clone(), tid.clone(), ev.clone()));
                }
            }

            let (instance_id, reason) = match refusal {
                Some(reason) => (None, reason),
                None => {
                    // Instantiate graph with extracted context.
                    let inst_id = self.start_instance(&gid, context.clone())?;
                    if let Some(eid) = &ev_id {
                        self.trigger_dedup_events.insert(format!("{gid}|{tid}|{eid}"));
                    }
                    // An instance receives the batch that starts it. The event of a firing kept from an earlier
                    // epoch was put to the instances of that epoch: the one it starts now is given it here.
                    if refused_before {
                        if let (Some(ev), Some(at)) = (&ev_opt, self.instances.row_of_text(&inst_id)) {
                            let compiled = self.instances.compiled.clone();
                            let arrived = crate::routing::arrive(std::slice::from_ref(ev), &compiled, &mut self.schemas, &mut self.instances.names);
                            self.event_index.route_to(&mut self.instances, at, &arrived);
                        }
                    }
                    *self.trigger_counts.entry(repeat_key.clone()).or_insert(0) += 1;
                    self.trigger_last_tick.insert(repeat_key.clone(), self.tick);
                    activated_this_epoch += 1;
                    (Some(inst_id), "ACTIVATED".to_string())
                }
            };
            // The trace has each decision once: a firing still refused for budget has its decision already, and so
            // has a condition whose decision is the one it had.
            let recorded = match &condition_key {
                Some(key) => {
                    let changed = self.trigger_condition_last.get(key) != Some(&reason);
                    self.trigger_condition_last.insert(key.clone(), reason.clone());
                    changed || instance_id.is_some()
                }
                None => !(refused_before && reason == "BUDGET_EXHAUSTED"),
            };
            if recorded {
                self.activation_trace.push(ActivationDecision {
                    tick: self.tick,
                    graph_id: gid,
                    trigger_id: tid,
                    event_id: ev_id,
                    dedup_key: repeat_key,
                    context,
                    activated: instance_id.is_some(),
                    instance_id,
                    reason,
                });
            }
        }
        Ok(pending)
    }

    /// Bounded structural reachability analysis (spec 25.2, AT-36).
    /// Exhausted budget returns `ReachabilityClass::Unknown`, never `StructurallyUnreachable` or `ProvenUnreachable`.
    pub fn analyze_reachability(graph: &GraphDef, target_node: &str, max_states: usize) -> ReachabilityReport {
        if !graph.nodes.contains_key(target_node) {
            return ReachabilityReport {
                target_node: target_node.into(),
                classification: ReachabilityClass::StructurallyUnreachable,
                witness_path: vec![],
                states_explored: 0,
            };
        }
        // BFS over dependency graph: a node is reachable if all its `Requires` sources are reachable.
        let mut explored = 0usize;
        let mut reachable: BTreeSet<String> = BTreeSet::new();
        let mut witness: Vec<String> = Vec::new();
        loop {
            let mut progressed = false;
            for (nid, node) in &graph.nodes {
                if reachable.contains(nid) {
                    continue;
                }
                explored += 1;
                if explored > max_states {
                    return ReachabilityReport {
                        target_node: target_node.into(),
                        classification: ReachabilityClass::Unknown,
                        witness_path: vec![],
                        states_explored: explored - 1,
                    };
                }
                if is_statically_contradictory(&node.eligibility) {
                    continue;
                }
                let reqs_ok = graph
                    .edges
                    .iter()
                    .filter(|e| e.target_node == *nid && e.kind == EdgeKind::Requires)
                    .all(|e| reachable.contains(&e.source_node));
                if reqs_ok {
                    reachable.insert(nid.clone());
                    witness.push(nid.clone());
                    progressed = true;
                    if nid == target_node {
                        return ReachabilityReport {
                            target_node: target_node.into(),
                            classification: ReachabilityClass::WitnessedReachable,
                            witness_path: witness,
                            states_explored: explored,
                        };
                    }
                }
            }
            if !progressed {
                return ReachabilityReport {
                    target_node: target_node.into(),
                    classification: ReachabilityClass::StructurallyUnreachable,
                    witness_path: vec![],
                    states_explored: explored,
                };
            }
        }
    }

    /// Creates an isolated counterfactual analysis branch that cannot dispatch live requests (spec 26.1, AT-38).
    pub fn counterfactual_branch(&self) -> OmenDomain {
        let mut clone = self.clone();
        clone.analysis_mode = true;
        clone
    }

    // ---------------------------------------------------------------- Persistence & Invariants (AT-39, AT-40, AT-47, §30.1)

    /// The domain's semantic state in canonical form (spec 6): everything that decides what it does next and
    /// what it answers to a state query, and nothing else. Not in it: the journal (history, carried beside the
    /// state in a checkpoint), the selection explanations (a diagnostic, spec 24.2), the decision point (the
    /// host's, set again after a load) and the analysis mode (the receiver's own).
    pub fn canonical_state(&self) -> Value {
        self.state_value(&self.content.manifest_hash())
    }

    /// [`Self::canonical_state`] with the content hash the state is recorded under: this domain's own, or the one a
    /// checkpoint being migrated was made from ([`Self::migrate_checkpoint`]).
    fn state_value(&self, content_hash: &str) -> Value {
        let mut state = Value::map([
            ("domain_id", self.cfg.domain_id.as_str().into()),
            ("world_id", self.cfg.world_id.as_str().into()),
            ("content_hash", content_hash.into()),
            ("tick", self.tick.into()),
            ("revision", (self.revision as i64).into()),
            ("world_cursor", (self.world_cursor as i64).into()),
            ("instances", Value::Map(self.instances.iter().map(|(id, i)| (id.into(), i.to_value())).collect())),
            ("outbox", Value::Map(self.outbox.iter().map(|(id, r)| (id.into(), r.to_value())).collect())),
            ("reservations", Value::Map(self.reservations.iter().map(|(k, v)| (k.into(), v.as_str().into())).collect())),
            ("input_receipts", Value::Map(self.input_receipts.iter().map(|(id, r)| (id.into(), r.to_value())).collect())),
            ("next_id", (self.next_id as i64).into()),
            ("next_event_seq", (self.next_event_seq as i64).into()),
        ]);
        // World holds asked for on behalf of roles; written only when there are any.
        if !self.holds.is_empty() {
            let holds = self.holds.iter().map(|(id, (i, r, e))| (id.into(), Value::map([("instance", i.as_str().into()), ("role", r.as_str().into()), ("entity", e.as_str().into())]))).collect();
            if let Value::Map(m) = &mut state {
                m.insert("holds".into(), Value::Map(holds));
            }
        }
        if !self.trigger_dedup_events.is_empty() {
            if let Value::Map(m) = &mut state {
                m.insert(
                    "trigger_dedup_events".into(),
                    Value::List(self.trigger_dedup_events.keys().into_iter().map(|s| Value::from(s)).collect()),
                );
            }
        }
        if !self.trigger_counts.is_empty() {
            if let Value::Map(m) = &mut state {
                m.insert(
                    "trigger_counts".into(),
                    Value::Map(self.trigger_counts.iter().map(|(k, v)| (k.into(), (*v as i64).into())).collect()),
                );
            }
        }
        if !self.trigger_last_tick.is_empty() {
            if let Value::Map(m) = &mut state {
                m.insert(
                    "trigger_last_tick".into(),
                    Value::Map(self.trigger_last_tick.iter().map(|(k, v)| (k.into(), (*v).into())).collect()),
                );
            }
        }
        if !self.trigger_condition_last.is_empty() {
            if let Value::Map(m) = &mut state {
                m.insert("trigger_condition_last".into(), Value::Map(self.trigger_condition_last.iter().map(|(k, v)| (k.into(), v.as_str().into())).collect()));
            }
        }
        if !self.budget_use.is_empty() {
            if let Value::Map(m) = &mut state {
                let accounts = self.budget_use.iter().map(|(a, (period, used))| (a.into(), Value::map([("period", (*period).into()), ("used", (*used).into())])));
                m.insert("budget_use".into(), Value::Map(accounts.collect()));
            }
        }
        if let Some(c) = &self.continuation {
            if let Value::Map(m) = &mut state {
                let mut cm = BTreeMap::from([
                    ("token".into(), Value::from(c.token.as_str())),
                    ("tick".into(), c.tick.into()),
                    ("world_revision".into(), (c.world_revision as i64).into()),
                    ("world_cursor".into(), (c.world_cursor as i64).into()),
                ]);
                if c.world_provider_revision != format!("r{}", c.world_revision) {
                    cm.insert("world_provider_revision".into(), Value::from(c.world_provider_revision.as_str()));
                }
                m.insert("continuation".into(), Value::Map(cm.into()));
            }
        }
        if !self.trigger_backlog.is_empty() {
            if let Value::Map(m) = &mut state {
                let pending = self.trigger_backlog.iter().map(|(gid, tid, ev)| Value::map([("graph", gid.as_str().into()), ("trigger", tid.as_str().into()), ("event", ev.to_value())]));
                m.insert("trigger_backlog".into(), Value::List(pending.collect()));
            }
        }
        if let Some(rev) = &self.world_revision {
            if let Value::Map(m) = &mut state {
                m.insert("world_revision".into(), rev.as_str().into());
            }
        }
        if let Some(pid) = &self.world_provider_id {
            if let Value::Map(m) = &mut state {
                m.insert("world_provider_id".into(), pid.as_str().into());
            }
        }
        if let Some(ep) = self.execution_epoch {
            if let Value::Map(m) = &mut state {
                m.insert("execution_epoch".into(), (ep as i64).into());
            }
        }
        // What retention expired, once anything has (a checkpoint written before limits existed has none).
        if self.expired != ExpiredDetail::default() {
            if let Value::Map(m) = &mut state {
                m.insert("expired_detail".into(), self.expired_detail_report());
            }
        }
        if self.gateway_input_seq > 0 || !self.pending_gateway_inputs.is_empty() {
            if let Value::Map(m) = &mut state {
                m.insert("gateway_input_seq".into(), (self.gateway_input_seq as i64).into());
                m.insert(
                    "pending_gateway_inputs".into(),
                    Value::List(self.pending_gateway_inputs.iter().map(QueuedGatewayInput::to_value).collect()),
                );
            }
        }
        state
    }

    pub fn state_hash(&self) -> String {
        json::hash(&self.canonical_state())
    }

    /// Exports a checksummed checkpoint envelope (spec 27.1, AT-39) in the form [`CHECKPOINT_FORMAT_VERSION`]:
    /// the body names the format, the domain, the world and the content it was made from, and holds the canonical
    /// state with its hash and the journal; the checksum is over the body.
    pub fn export_checkpoint(&self) -> Value {
        self.checkpoint_envelope(&self.content.manifest_hash(), &[])
    }

    /// The envelope [`Self::export_checkpoint`] writes, for a state recorded under `content_hash` that has had
    /// `migrations` applied to it (none for a state exported as it ran). The body names the format and the engine
    /// version (spec 27.1: "Store format and engine versions"), the domain, the world and the content, the canonical
    /// state with its hash, the journal, the traces, the migrations applied and the record schema of the pending
    /// requests in the state; the checksum is over the body.
    fn checkpoint_envelope(&self, content_hash: &str, migrations: &[&'static str]) -> Value {
        let state = self.state_value(content_hash);
        let state_hash = json::hash(&state).as_str().into();
        let body = Value::map([
            ("format_version", CHECKPOINT_FORMAT_VERSION.into()),
            ("engine_version", crate::vocabulary::VERSION.into()),
            ("domain_id", self.cfg.domain_id.as_str().into()),
            ("world_id", self.cfg.world_id.as_str().into()),
            ("content_hash", content_hash.into()),
            ("state", state),
            ("state_hash", state_hash),
            ("journal", Value::List(self.journal.iter().map(NarrativeEvent::to_value).collect())),
            (
                "traces",
                Value::map([
                    ("selection", Value::Map(self.selection_traces.iter().map(|(o, t)| (o.into(), t.to_value())).collect())),
                    ("activation", Value::List(self.activation_trace.iter().map(ActivationDecision::to_value).collect())),
                ]),
            ),
            ("migrations", Value::List(migrations.iter().map(|m| Value::from(*m)).collect())),
            ("request_schema_version", (REQUEST_SCHEMA_VERSION as i64).into()),
        ]);
        let checksum = json::hash(&body);
        Value::map([("body", body), ("checksum", checksum.as_str().into())])
    }

    /// The checkpoint's body, once its checksum is verified (spec 27.1, 27.3 step 1).
    fn checkpoint_body(cp: &Value) -> Result<&Value> {
        let body = req(cp, "body")?;
        if json::hash(body) != req_str(cp, "checksum")? {
            return Err(NexusError::new(ErrorCode::InvalidSchema, "omen checkpoint checksum mismatch"));
        }
        Ok(body)
    }

    /// Whether the body is a checkpoint this domain could restore: its format, its domain, its world and its
    /// content (spec 27.3 step 1: versions, world identity, content). The provider's history is the world's to
    /// check, in [`Self::validate_checkpoint_compatibility`].
    fn check_envelope(&self, body: &Value) -> Result<()> {
        let incompatible = |m: String| NexusError::new(ErrorCode::IncompatibleVersion, m);
        let version = req_int(body, "format_version")?;
        if version != CHECKPOINT_FORMAT_VERSION {
            return Err(incompatible(format!("unsupported omen checkpoint format {version}")));
        }
        let domain_id = req_str(body, "domain_id")?;
        if domain_id != self.cfg.domain_id {
            return Err(incompatible(format!("the checkpoint is of domain {domain_id}, not {}", self.cfg.domain_id)));
        }
        let world_id = req_str(body, "world_id")?;
        if world_id != self.cfg.world_id {
            return Err(incompatible(format!("the checkpoint is of world {world_id}, not {}", self.cfg.world_id)));
        }
        let content_hash = req_str(body, "content_hash")?;
        if content_hash != self.content.manifest_hash()
            && !self.cfg.archived_references.accepted_content_hashes.contains(&content_hash)
        {
            return Err(incompatible(format!("the checkpoint was made from other content ({content_hash}); this domain runs {}", self.content.manifest_hash())));
        }
        Ok(())
    }

    /// The checkpoint in the current format ([`CHECKPOINT_FORMAT_VERSION`]), on a copy: the checkpoint itself when it
    /// already is, else with the registered migrations ([`registered_checkpoint_migrations`]) applied in order, each
    /// a pure transformation of the serialized envelope that declares its source and target versions (spec 27.3 step
    /// 2: "Apply registered migrations to copies of the records"; 27.4). The source is not modified. A checkpoint of a
    /// format no declared migration starts from is refused `IncompatibleVersion`, as is one whose pending requests are
    /// at a record schema this engine does not read.
    pub fn migrate_checkpoint(checkpoint: &Value) -> Result<Value> {
        Ok(Self::migrated(checkpoint)?.unwrap_or_else(|| checkpoint.clone()))
    }

    /// [`Self::migrate_checkpoint`] without the copy when the checkpoint is already current: `None` then.
    fn migrated(checkpoint: &Value) -> Result<Option<Value>> {
        let mut version = req_int(Self::checkpoint_body(checkpoint)?, "format_version")?;
        if version == CHECKPOINT_FORMAT_VERSION {
            return Ok(None);
        }
        let mut current = checkpoint.clone();
        while version != CHECKPOINT_FORMAT_VERSION {
            let Some(migration) = registered_checkpoint_migrations().iter().find(|m| m.from == version) else {
                let declared: Vec<String> = registered_checkpoint_migrations().iter().map(|m| format!("{} (format {} to {})", m.id, m.from, m.to)).collect();
                return Err(NexusError::new(
                    ErrorCode::IncompatibleVersion,
                    format!("unsupported omen checkpoint format {version}: this engine reads format {CHECKPOINT_FORMAT_VERSION} and has the declared migrations {}", declared.join(", ")),
                ));
            };
            current = (migration.transform)(&current)?;
            version = req_int(Self::checkpoint_body(&current)?, "format_version")?;
        }
        Ok(Some(current))
    }

    /// The declared migration from checkpoint format 1 to 2 ([`CHECKPOINT_MIGRATION_1_TO_2`]). Format 1 (BA-CAR-001
    /// and BA-CAR-002 fix round 1) is the state of this engine with the record fields it did not write yet left
    /// unsaid: a matched event's `sequence`, a request's `attempt`, `schema_version`, `binding_references` and
    /// `expected_provider_revision`, an obligation's `priority`, an instance's `blocked_milestones`, and the traces.
    /// The migration reads the format-1 records with the meaning each unsaid field has (the readers' declared
    /// defaults), verifies the state against the hash its writer recorded, and writes the state again in the
    /// canonical form of format 2, with the migration in the body's ledger. Stable ids, terminal outcomes and the
    /// journal's events are carried as they are. A pending request at another record schema is refused: no request
    /// migration is declared.
    fn migrate_format_1_to_2(checkpoint: &Value) -> Result<Value> {
        let body = Self::checkpoint_body(checkpoint)?;
        let version = req_int(body, "format_version")?;
        if version != LEGACY_CHECKPOINT_FORMAT_VERSION {
            return Err(NexusError::new(
                ErrorCode::IncompatibleVersion,
                format!("migration {CHECKPOINT_MIGRATION_1_TO_2} reads checkpoint format {LEGACY_CHECKPOINT_FORMAT_VERSION}, not {version}"),
            ));
        }
        let (domain_id, world_id, content_hash) = (req_str(body, "domain_id")?, req_str(body, "world_id")?, req_str(body, "content_hash")?);
        // A domain to read the records into that has no content and configuration of its own: the migration reads
        // and writes records, and a host's content and configuration are applied when what it returns is restored.
        let reader = OmenDomain::create_domain(DomainConfig::new(&domain_id, &world_id, 0), ContentPack::new("omen:checkpoint_migration", "1"), &BTreeSet::new())?;
        let (mut restored, _) = reader.parse_checkpoint_body(body)?;
        // Backfill spec 17/18 event references and relevant bindings omitted by format-1 writers from the
        // checkpoint's own journal and occurrences so resumed format-1 runs match format-2 runs bit-for-bit.
        let mut ob_events: BTreeMap<String, String> = BTreeMap::new();
        let mut assert_events: BTreeMap<String, String> = BTreeMap::new();
        for ev in &restored.journal {
            if ev.event_type == JournalEventType::ObligationOpened.as_str() {
                if let Some(oid) = ev.payload.get("obligation_id").and_then(Value::as_str) {
                    ob_events.entry(oid.to_string()).or_insert_with(|| ev.event_id.clone());
                }
            } else if ev.event_type == JournalEventType::AssertionEstablished.as_str()
                || ev.event_type == JournalEventType::AssertionReinterpreted.as_str()
            {
                if let Some(aid) = ev.payload.get("assertion_id").and_then(Value::as_str) {
                    assert_events.entry(aid.to_string()).or_insert_with(|| ev.event_id.clone());
                }
            }
        }
        for inst in restored.instances.values_mut() {
            let occ_bindings: BTreeMap<String, BTreeMap<String, Vec<String>>> = inst
                .occurrences
                .iter()
                .map(|(oid, o)| (oid.clone(), o.bindings.clone()))
                .collect();
            for ob in inst.obligations.values_mut() {
                if ob.opening_event_id.is_none() {
                    ob.opening_event_id = ob_events.get(&ob.obligation_id).cloned();
                }
                if ob.relevant_bindings.is_empty() {
                    if let Some(b) = occ_bindings.get(&ob.opening_occurrence_id) {
                        if !b.is_empty() {
                            ob.relevant_bindings = b.clone();
                        }
                    }
                }
            }
            for a in inst.assertions.values_mut() {
                if a.creation_event_id.is_none() {
                    a.creation_event_id = assert_events.get(&a.assertion_id).cloned();
                }
            }
        }
        Ok(restored.checkpoint_envelope(&content_hash, &[CHECKPOINT_MIGRATION_1_TO_2]))
    }

    /// Validates checkpoint compatibility against a world (checksum, format, domain, world, content, and provider
    /// cursor continuity; AT-40, AT-47): what a host with the world in hand asks before a restore.
    pub fn validate_checkpoint_compatibility(&self, cp: &Value, world: &dyn WorldView) -> Result<()> {
        let current = Self::migrate_checkpoint(cp)?;
        let body = Self::checkpoint_body(&current)?;
        self.check_envelope(body)?;
        if req_str(body, "world_id")? != world.world_id() {
            return Err(NexusError::new(ErrorCode::IncompatibleVersion, "world_id mismatch"));
        }
        let saved_cursor = req_int(req(body, "state")?, "world_cursor")? as u64;
        if world.cursor() < saved_cursor {
            return Err(NexusError::new(ErrorCode::HistoryGap, "provider history is behind saved narrative cursor"));
        }
        Ok(())
    }

    /// Restores the domain from a checkpoint of the form [`Self::export_checkpoint`] writes (spec 27.3, AT-39,
    /// AT-40): the state and the journal as they were saved, the state verified against the saved hash and the
    /// invariants. Refused, with the domain as it was: a body that does not match its checksum or a state that is
    /// not the one hashed (`InvalidSchema`), and a checkpoint of another format, domain, world or content
    /// (`IncompatibleVersion`: a checkpoint is locked to the pack it was made from). The provider's history is not
    /// checked here (the trait has no world): a host asks [`Self::validate_checkpoint_compatibility`] (AT-47).
    /// Nothing is evaluated and no node is activated: the next epoch is the host's call. The configuration, the
    /// content, the analysis mode and the decision point are the receiver's. The selection and activation traces
    /// carried in the body are restored with the state, so a decision made before the save is explained after it
    /// (spec 23).
    pub fn restore_checkpoint(&mut self, checkpoint: &Value) -> Result<()> {
        // Steps 1 and 2: the checksum is verified, and the checkpoint is brought to the current format on a copy
        // through the registered migrations ([`Self::migrate_checkpoint`]); one of a format none is declared for is
        // refused here, with the domain as it was and the checkpoint as it is.
        let migrated = Self::migrated(checkpoint)?;
        let current = migrated.as_ref().unwrap_or(checkpoint);
        let body = Self::checkpoint_body(current)?;
        self.check_envelope(body)?;
        let (restored, saved_hash) = self.parse_checkpoint_body(body)?;
        self.finish_restore(restored, saved_hash, body)
    }

    /// Spec 27.3 steps 1 and 3 for a body of the current format: the state is verified against its hash, and its
    /// records are read into a domain that has this domain's configuration and content (nothing is checked against
    /// the content here: that is [`Self::check_envelope`] and [`Self::finish_restore`]). A field a record does not
    /// carry is read as what the format leaves unsaid; a value that is not what its field means is refused. A
    /// pending request at a record schema this engine does not read is refused `INCOMPATIBLE_VERSION` (spec 27.4:
    /// "Migrate pending request schemas only when the receiving adapter supports the migration": no request
    /// migration is declared, and a finished request's record is history, kept as it is). Returns the domain and the
    /// saved state hash.
    fn parse_checkpoint_body(&self, body: &Value) -> Result<(OmenDomain, String)> {
        let state = req(body, "state")?;
        let saved_hash = req_str(body, "state_hash")?;
        if json::hash(state) != saved_hash {
            return Err(NexusError::new(ErrorCode::InvalidSchema, "omen checkpoint state does not match its state hash"));
        }
        let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, m);
        let restored = OmenDomain {
            cfg: self.cfg.clone(),
            content: self.content.clone(),
            tick: req_int(state, "tick")?,
            revision: u64::try_from(req_int(state, "revision")?).map_err(|_| bad("revision out of range".into()))?,
            world_cursor: u64::try_from(req_int(state, "world_cursor")?).map_err(|_| bad("world_cursor out of range".into()))?,
            world_revision: match state.get("world_revision") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(_) => return Err(bad("field \"world_revision\" must be a string".into())),
            },
            world_provider_id: match state.get("world_provider_id") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(_) => return Err(bad("field \"world_provider_id\" must be a string".into())),
            },
            instances: {
                let records: BTreeMap<String, GraphInstance> = crate::state::record_map(state, "instances", GraphInstance::from_value)?;
                let mut table = InstanceTable::new(self.instances.names.clone(), self.instances.compiled.clone());
                for (id, inst) in records {
                    table.insert(id, inst);
                }
                table
            },
            schemas: self.schemas.clone(),
            outbox: Outbox::from_rows(self.labels().clone(), crate::state::record_map::<_, Vec<_>>(state, "outbox", ExternalRequest::from_value)?),
            reservations: Reservations::load(self.labels().clone(), crate::state::record_map::<_, Vec<_>>(state, "reservations", |x| x.as_str().map(str::to_string).ok_or_else(|| bad("a reservation must name its occurrence".into())))?),
            holds: match state.get("holds") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m.iter().map(|(id, h)| Ok((id.into(), (req_str(h, "instance")?, req_str(h, "role")?, req_str(h, "entity")?)))).collect::<Result<BTreeMap<_, _>>>()?,
                Some(_) => return Err(bad("field \"holds\" must be a map".into())),
            },
            journal: req(body, "journal")?
                .as_list()
                .ok_or_else(|| bad("field \"journal\" must be a list".into()))?
                .iter()
                .map(NarrativeEvent::from_value)
                .collect::<Result<Vec<_>>>()?,
            input_receipts: InputReceipts::load(self.labels().clone(), crate::state::record_map::<_, Vec<_>>(state, "input_receipts", StoredInputReceipt::from_value)?),
            gateway_input_seq: match state.get("gateway_input_seq") {
                None | Some(Value::Null) => 0,
                Some(Value::Int(n)) if *n >= 0 => *n as u64,
                Some(_) => return Err(bad("field \"gateway_input_seq\" must be a non-negative integer".into())),
            },
            pending_gateway_inputs: match state.get("pending_gateway_inputs") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::List(l)) => l.iter().map(QueuedGatewayInput::from_value).collect::<Result<Vec<_>>>()?,
                Some(_) => return Err(bad("field \"pending_gateway_inputs\" must be a list".into())),
            },
            // The traces (spec 23), when the checkpoint carries them; one written before they were carried has none.
            selection_traces: match body.get("traces").and_then(|t| t.get("selection")) {
                None => SelectionTraces::default(),
                Some(Value::Map(m)) => SelectionTraces::from_entries(
                    m.iter().map(|(o, t)| Ok((o.as_str().to_string(), SelectionExplanation::from_value(t)?))).collect::<Result<Vec<_>>>()?,
                ),
                Some(_) => return Err(bad("field \"traces.selection\" must be a map".into())),
            },
            activation_trace: match body.get("traces").and_then(|t| t.get("activation")) {
                None => Vec::new(),
                Some(Value::List(l)) => l.iter().map(ActivationDecision::from_value).collect::<Result<_>>()?,
                Some(_) => return Err(bad("field \"traces.activation\" must be a list".into())),
            },
            trigger_dedup_events: match state.get("trigger_dedup_events") {
                None => TriggerDedup::default(),
                Some(Value::List(l)) => TriggerDedup::from_keys(
                    l.iter()
                        .map(|x| x.as_str().map(str::to_string).ok_or_else(|| bad("trigger_dedup_events must be strings".into())))
                        .collect::<Result<Vec<_>>>()?,
                ),
                Some(_) => return Err(bad("field \"trigger_dedup_events\" must be a list".into())),
            },
            trigger_counts: match state.get("trigger_counts") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m
                    .iter()
                    .map(|(k, v)| {
                        let n = v.as_int().and_then(|i| u32::try_from(i).ok()).ok_or_else(|| bad("trigger_counts must be non-negative ints".into()))?;
                        Ok((k.into(), n))
                    })
                    .collect::<Result<BTreeMap<_, _>>>()?,
                Some(_) => return Err(bad("field \"trigger_counts\" must be a map".into())),
            },
            trigger_last_tick: match state.get("trigger_last_tick") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m
                    .iter()
                    .map(|(k, v)| {
                        let t = v.as_int().ok_or_else(|| bad("trigger_last_tick must be ints".into()))?;
                        Ok((k.into(), t))
                    })
                    .collect::<Result<BTreeMap<_, _>>>()?,
                Some(_) => return Err(bad("field \"trigger_last_tick\" must be a map".into())),
            },
            trigger_condition_last: match state.get("trigger_condition_last") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m
                    .iter()
                    .map(|(k, v)| Ok((k.into(), v.as_str().ok_or_else(|| bad("trigger_condition_last must be strings".into()))?.to_string())))
                    .collect::<Result<BTreeMap<_, _>>>()?,
                Some(_) => return Err(bad("field \"trigger_condition_last\" must be a map".into())),
            },
            trigger_backlog: match state.get("trigger_backlog") {
                None => Vec::new(),
                Some(Value::List(l)) => l
                    .iter()
                    .map(|x| {
                        let text = |key: &str| x.get(key).and_then(Value::as_str).map(str::to_string).ok_or_else(|| bad(format!("trigger_backlog entry needs {key}")));
                        let event = nexus::Event::from_value(x.get("event").ok_or_else(|| bad("trigger_backlog entry needs event".into()))?)?;
                        Ok((text("graph")?, text("trigger")?, event))
                    })
                    .collect::<Result<Vec<_>>>()?,
                Some(_) => return Err(bad("field \"trigger_backlog\" must be a list".into())),
            },
            next_id: u64::try_from(req_int(state, "next_id")?).map_err(|_| bad("next_id out of range".into()))?,
            next_event_seq: u64::try_from(req_int(state, "next_event_seq")?).map_err(|_| bad("next_event_seq out of range".into()))?,
            analysis_mode: self.analysis_mode,
            expired: match state.get("expired_detail") {
                None => ExpiredDetail::default(),
                Some(x) => ExpiredDetail {
                    selection_traces_expired: u64::try_from(req_int(x, "selection_traces_expired")?).map_err(|_| bad("expired_detail out of range".into()))?,
                    activation_decisions_expired: u64::try_from(req_int(x, "activation_decisions_expired")?).map_err(|_| bad("expired_detail out of range".into()))?,
                    journal_events_compacted: u64::try_from(req_int(x, "journal_events_compacted")?).map_err(|_| bad("expired_detail out of range".into()))?,
                    consumed_event_records_expired: u64::try_from(req_int(x, "consumed_event_records_expired")?).map_err(|_| bad("expired_detail out of range".into()))?,
                },
            },
            execution_epoch: match state.get("execution_epoch") {
                None | Some(Value::Null) => self.cfg.execution_epoch,
                Some(Value::Int(n)) if *n >= 0 => Some(*n as u64),
                Some(_) => return Err(bad("field \"execution_epoch\" must be a non-negative integer".into())),
            },
            unshortened: None,
            decision_point: None,
            event_index: EventIndex::default(),
            attention: Attention::default(),
            last_epoch_work: EpochWork::default(),
            report_deferred: self.report_deferred,
            budget_use: match state.get("budget_use") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m.iter().map(|(a, x)| Ok((a.into(), (req_int(x, "period")?, req_int(x, "used")?)))).collect::<Result<_>>()?,
                Some(_) => return Err(bad("field \"budget_use\" must be a map".into())),
            },
            continuation: match state.get("continuation") {
                None => None,
                Some(c) => {
                    let count = |k: &str| -> Result<u64> { u64::try_from(req_int(c, k)?).map_err(|_| bad(format!("continuation {k} out of range"))) };
                    let world_revision = count("world_revision")?;
                    let world_provider_revision = c
                        .get("world_provider_revision")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("r{world_revision}"));
                    Some(Continuation {
                        token: req_str(c, "token")?,
                        tick: req_int(c, "tick")?,
                        world_revision,
                        world_cursor: count("world_cursor")?,
                        world_provider_revision,
                    })
                }
            },
        };
        for r in restored.outbox.values().filter(|r| !r.status.is_terminal()) {
            if !r.schema_is_current() {
                return Err(NexusError::new(
                    ErrorCode::IncompatibleVersion,
                    format!("pending request {} is at record schema {}; this engine reads schema {} and declares no migration for it", r.request_id, r.schema_version, REQUEST_SCHEMA_VERSION),
                ));
            }
        }
        Ok((restored, saved_hash))
    }

    /// Spec 27.3 steps 2 and 4 to 8 on a parsed checkpoint: the archived-reference replacements are applied to
    /// copies of the records when the checkpoint was made from other content, the state is verified against the saved
    /// hash when the content is unchanged, the journal cursor is the journal's head, the invariants hold, and the
    /// domain is replaced. Any refusal leaves the domain as it was.
    fn finish_restore(&mut self, mut restored: OmenDomain, saved_hash: String, body: &Value) -> Result<()> {
        let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, m);
        // Spec 27.3 step 2 & 27.4: apply explicit replacement rules to copies of the restored records when migrating
        // from an accepted earlier content hash.
        let cp_content_hash = req_str(body, "content_hash")?;
        let migrated_content = cp_content_hash != restored.content.manifest_hash();
        if migrated_content {
            let arch = &restored.cfg.archived_references;
            for inst in restored.instances.values_mut() {
                if let Some(new_gid) = arch.graph_replacements.get(&inst.graph_id) {
                    inst.graph_id = new_gid.clone();
                }
                let gid = inst.graph_id.clone();
                for occ in inst.occurrences.values_mut() {
                    if let Some(new_nid) = arch.node_replacements.get(&(gid.clone(), occ.node_id.clone())) {
                        if occ.repeat_key == occ.node_id {
                            occ.repeat_key = new_nid.clone();
                        }
                        occ.node_id = new_nid.clone();
                    }
                    let remapped_bindings: BTreeMap<String, Vec<String>> = occ
                        .bindings
                        .iter()
                        .map(|(r, ents)| {
                            let nr = arch.role_replacements.get(&(gid.clone(), r.clone())).cloned().unwrap_or_else(|| r.clone());
                            (nr, ents.clone())
                        })
                        .collect();
                    occ.bindings = remapped_bindings;
                }
                let remapped_inst_bindings: BTreeMap<String, BindingRecord> = inst
                    .bindings
                    .iter()
                    .map(|(r, b)| {
                        let nr = arch.role_replacements.get(&(gid.clone(), r.clone())).cloned().unwrap_or_else(|| r.clone());
                        let mut nb = b.clone();
                        nb.role_id = nr.clone();
                        (nr, nb)
                    })
                    .collect();
                inst.bindings = remapped_inst_bindings;
                for ob in inst.obligations.values_mut() {
                    if let Some(new_ob) = arch.obligation_replacements.get(&(gid.clone(), ob.definition_id.clone())) {
                        ob.definition_id = new_ob.clone();
                    }
                }
                let remap_node_map_u32 = |m: &BTreeMap<String, u32>| -> BTreeMap<String, u32> {
                    m.iter()
                        .map(|(k, v)| (arch.node_replacements.get(&(gid.clone(), k.clone())).cloned().unwrap_or_else(|| k.clone()), *v))
                        .collect()
                };
                inst.node_selected_counts = remap_node_map_u32(&inst.node_selected_counts);
                inst.node_terminal_counts = remap_node_map_u32(&inst.node_terminal_counts);
                inst.repeat_selected_counts = remap_node_map_u32(&inst.repeat_selected_counts);
                inst.repeat_terminal_counts = remap_node_map_u32(&inst.repeat_terminal_counts);
                inst.node_last_tick = inst
                    .node_last_tick
                    .iter()
                    .map(|(k, v)| (arch.node_replacements.get(&(gid.clone(), k.clone())).cloned().unwrap_or_else(|| k.clone()), *v))
                    .collect();
                inst.urgency_adjustments = inst
                    .urgency_adjustments
                    .iter()
                    .map(|(k, v)| (arch.node_replacements.get(&(gid.clone(), k.clone())).cloned().unwrap_or_else(|| k.clone()), *v))
                    .collect();
            }
        }
        restored.rebuild_index();
        // Spec 27.3 steps 4-5: verify the state hash when the schema and content are unchanged,
        // the journal cursor is the journal's head, and the invariants hold.
        // ... under the content hash the checkpoint records its state with: the receiver's own, or an earlier one it
        // accepts for the same definitions (a definition's hash is over its derived form, which a new engine release
        // can change without the content changing).
        if !migrated_content {
            let hash = json::hash(&restored.state_value(cp_content_hash.as_str())).as_str().to_string();
            if hash != saved_hash {
                return Err(bad(format!("restored state hashes to {hash}, not the saved {saved_hash}")));
            }
        }
        let expected_head = restored.journal.last().map_or(1, |e| e.sequence + 1);
        if restored.next_event_seq != expected_head {
            return Err(bad("the journal cursor is not the journal's head".into()));
        }
        restored.check_invariants()?;
        restored.decision_point = self.decision_point.take();
        *self = restored;
        Ok(())
    }

    /// Reconciles every non-terminal `"world"` outbox request against the receiver's receipt store (`world.status`)
    /// after a restore or crash boundary (spec 27.3 step 6: "Reconcile each pending external request against the
    /// receiver's receipt store"; AT-23). Returns `(request_id, reconciled_status)` for each request whose status
    /// was confirmed by the receiver. Requests unknown to the receiver (`UNKNOWN_REFERENCE`) remain pending for
    /// dispatch; transport/provider errors abort reconciliation without enabling duplicate dispatch.
    pub fn reconcile_pending_requests(&mut self, world: &dyn nexus::Provider) -> Result<Vec<(String, RequestStatus)>> {
        let open_world_reqs: Vec<(String, RequestStatus)> = self
            .outbox
            .iter()
            .filter(|(_, r)| r.target_adapter == "world" && !r.status.is_terminal())
            .map(|(id, r)| (id.clone(), r.status))
            .collect();
        let mut reconciled = Vec::new();
        for (req_id, cur_status) in open_world_reqs {
            match world.status(&req_id) {
                Ok(receipt) => {
                    let mapped = match receipt.status {
                        Status::Completed => Some(("completed", RequestStatus::Completed)),
                        Status::Failed | Status::Rejected => Some(("failed", RequestStatus::Failed)),
                        Status::Cancelled => Some(("cancelled", RequestStatus::Cancelled)),
                        Status::Expired => Some(("expired", RequestStatus::Expired)),
                        _ => None,
                    };
                    if let Some((st_str, st_enum)) = mapped {
                        let cmd_id = format!("reconcile:{req_id}:{st_str}");
                        self.submit_input(
                            &cmd_id,
                            InputType::RecordTaskResult.as_str(),
                            None,
                            Value::map([("request_id", req_id.as_str().into()), ("status", st_str.into()), ("result", receipt.details)]),
                        )?;
                        reconciled.push((req_id, st_enum));
                    } else if cur_status == RequestStatus::Pending || cur_status == RequestStatus::Dispatched {
                        let cmd_id = format!("reconcile:{req_id}:ack");
                        self.submit_input(
                            &cmd_id,
                            InputType::RecordRequestAck.as_str(),
                            None,
                            Value::map([("request_id", req_id.as_str().into())]),
                        )?;
                        reconciled.push((req_id, RequestStatus::Acknowledged));
                    }
                }
                Err(e) if e.code == ErrorCode::UnknownReference => {
                    if cur_status == RequestStatus::CancelRequested {
                        // Receiver has no record of this cancelled request: transition CancelRequested -> Cancelled.
                        let cmd_id = format!("reconcile:{req_id}:cancelled");
                        self.submit_input(
                            &cmd_id,
                            InputType::RecordTaskResult.as_str(),
                            None,
                            Value::map([("request_id", req_id.as_str().into()), ("status", "cancelled".into())]),
                        )?;
                        reconciled.push((req_id, RequestStatus::Cancelled));
                    }
                    // Otherwise receiver has no record of this request yet; leave it in its restored status.
                }
                Err(e) => return Err(e),
            }
        }
        Ok(reconciled)
    }

    /// Reconciles every non-terminal world request against `world`'s receipt store AND issues `Provider::cancel`
    /// for any live `CancelRequested` request that the receiver still holds non-terminal (spec 16.2, 20, 27.3 step 6).
    pub fn reconcile_and_cancel_pending_requests(&mut self, world: &mut dyn nexus::Provider) -> Result<Vec<(String, RequestStatus)>> {
        let open_world_reqs: Vec<(String, RequestStatus)> = self
            .outbox
            .iter()
            .filter(|(_, r)| r.target_adapter == "world" && !r.status.is_terminal())
            .map(|(id, r)| (id.clone(), r.status))
            .collect();
        let mut reconciled = Vec::new();
        for (req_id, cur_status) in open_world_reqs {
            match world.status(&req_id) {
                Ok(receipt) => {
                    let map_status = |st: Status| match st {
                        Status::Completed => Some(("completed", RequestStatus::Completed)),
                        Status::Failed | Status::Rejected => Some(("failed", RequestStatus::Failed)),
                        Status::Cancelled => Some(("cancelled", RequestStatus::Cancelled)),
                        Status::Expired => Some(("expired", RequestStatus::Expired)),
                        _ => None,
                    };
                    if let Some((st_str, st_enum)) = map_status(receipt.status) {
                        let cmd_id = format!("reconcile:{req_id}:{st_str}");
                        self.submit_input(
                            &cmd_id,
                            InputType::RecordTaskResult.as_str(),
                            None,
                            Value::map([("request_id", req_id.as_str().into()), ("status", st_str.into()), ("result", receipt.details)]),
                        )?;
                        reconciled.push((req_id, st_enum));
                    } else if cur_status == RequestStatus::CancelRequested {
                        match world.cancel(&req_id, "omen:cancel_requested") {
                            Ok(cancel_rcpt) => {
                                let (st_str, st_enum) = map_status(cancel_rcpt.status).unwrap_or(("cancelled", RequestStatus::Cancelled));
                                let cmd_id = format!("reconcile:{req_id}:{st_str}");
                                self.submit_input(
                                    &cmd_id,
                                    InputType::RecordTaskResult.as_str(),
                                    None,
                                    Value::map([("request_id", req_id.as_str().into()), ("status", st_str.into()), ("result", cancel_rcpt.details)]),
                                )?;
                                reconciled.push((req_id, st_enum));
                            }
                            Err(e) if e.code == ErrorCode::Unsupported => {
                                // Receiver does not support cancellation; leave CancelRequested until final receipt arrives.
                            }
                            Err(e) => return Err(e),
                        }
                    } else if cur_status == RequestStatus::Pending || cur_status == RequestStatus::Dispatched {
                        let cmd_id = format!("reconcile:{req_id}:ack");
                        self.submit_input(
                            &cmd_id,
                            InputType::RecordRequestAck.as_str(),
                            None,
                            Value::map([("request_id", req_id.as_str().into())]),
                        )?;
                        reconciled.push((req_id, RequestStatus::Acknowledged));
                    }
                }
                Err(e) if e.code == ErrorCode::UnknownReference => {
                    if cur_status == RequestStatus::CancelRequested {
                        let cmd_id = format!("reconcile:{req_id}:cancelled");
                        self.submit_input(
                            &cmd_id,
                            InputType::RecordTaskResult.as_str(),
                            None,
                            Value::map([("request_id", req_id.as_str().into()), ("status", "cancelled".into())]),
                        )?;
                        reconciled.push((req_id, RequestStatus::Cancelled));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(reconciled)
    }

    /// Restores a checkpoint and immediately performs spec 27.3 step 6 receipt-store reconciliation against `world`.
    pub fn restore_and_reconcile(&mut self, checkpoint: &Value, world: &dyn nexus::Provider) -> Result<Vec<(String, RequestStatus)>> {
        self.restore_checkpoint(checkpoint)?;
        self.reconcile_pending_requests(world)
    }

    /// Verifies the ten invariants of spec 30.1 over the domain's records, the first broken one named in the error as
    /// `invariant N: ...`. Invariant 10 is about the world, which the domain holds only while it evaluates: it is
    /// checked around `process_epoch` and `explain_candidate` (`world_unchanged`). In development and test builds
    /// the domain checks these after every committed transaction ("Check these invariants after every committed
    /// transaction in development and test builds").
    pub fn check_invariants(&self) -> Result<()> {
        let broken = |n: u32, what: String| Err(NexusError::new(ErrorCode::Internal, format!("invariant {n}: {what}")));
        // The journal's records by what they name, for 2 and 8.
        let named = |e: &NarrativeEvent, k: &str| e.payload.get(k).and_then(Value::as_str).map(str::to_string);
        let mut of_type: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        let mut terminal_records: BTreeMap<&str, usize> = BTreeMap::new();
        let mut binding_replaced_counts: BTreeMap<String, usize> = BTreeMap::new();
        for e in &self.journal {
            let key = match e.event_type.as_str() {
                "graph.instantiated" | "graph.suspended" | "graph.resumed" | "graph.resolved" | "graph.cancelled" | "graph.failed" | "diagnostic.cycle_detected" => Some(e.instance_id.clone()),
                "graph.milestone_blocked" => named(e, "group_id").map(|g| format!("{}|{g}", e.instance_id)),
                "binding.replaced" => named(e, "role_id").map(|r| {
                    let k = format!("{}|{r}", e.instance_id);
                    *binding_replaced_counts.entry(k.clone()).or_insert(0) += 1;
                    k
                }),
                "node.selected" => e.occurrence_id.clone(),
                "node.resolved" | "node.expired" | "node.invalidated" | "node.failed" | "node.cancelled" => {
                    if let Some(o) = e.occurrence_id.as_deref() {
                        *terminal_records.entry(o).or_insert(0) += 1;
                    }
                    e.occurrence_id.clone()
                }
                "obligation.opened" | "obligation.disposed" | "obligation.suspended" => named(e, "obligation_id"),
                "assertion.established" | "assertion.reinterpreted" => named(e, "assertion_id"),
                "disclosure.acknowledged" => named(e, "disclosure_id"),
                _ => None,
            };
            if let Some(k) = key {
                of_type.entry(e.event_type.as_str()).or_default().insert(k);
            }
        }
        let recorded = |t: &str, k: &str| of_type.get(t).map_or(false, |s| s.contains(k));

        // 1: Every runtime reference resolves or has an explicit archived reference policy (spec 27.4, 30.1 inv 1).
        let arch = &self.cfg.archived_references;
        for inst in self.instances.values() {
            let Some(g) = self.content.graphs.get(&inst.graph_id) else {
                if arch.is_archived_graph(&inst.graph_id) {
                    continue;
                }
                return broken(1, format!("instance {} names graph {}, which the content does not have", inst.instance_id, inst.graph_id));
            };
            for (rid, b) in &inst.bindings {
                if (!g.roles.contains_key(rid) && !arch.is_archived_role(&g.id, rid)) || b.role_id != *rid {
                    return broken(1, format!("instance {} binds role {rid}, which graph {} does not have", inst.instance_id, g.id));
                }
            }
            for o in inst.occurrences.values() {
                let node_ok = g.nodes.contains_key(&o.node_id) || (o.status.is_terminal() && arch.is_archived_node(&g.id, &o.node_id));
                if !node_ok || o.instance_id != inst.instance_id {
                    return broken(1, format!("occurrence {} names node {} of instance {}, which graph {} does not have", o.occurrence_id, o.node_id, o.instance_id, g.id));
                }
                if let Some(r) = o.bindings.keys().find(|r| !g.roles.contains_key(*r) && !arch.is_archived_role(&g.id, r)) {
                    return broken(1, format!("occurrence {} binds role {r}, which graph {} does not have", o.occurrence_id, g.id));
                }
                if let Some(r) = o.request_ids.iter().find(|r| !self.outbox.contains_key(*r)) {
                    return broken(1, format!("occurrence {} names request {r}, which the outbox does not have", o.occurrence_id));
                }
            }
            for ob in inst.obligations.values() {
                let ob_ok = g.obligations.contains_key(&ob.definition_id) || (ob.status.is_terminal() && arch.is_archived_obligation(&g.id, &ob.definition_id));
                if !ob_ok || ob.instance_id != inst.instance_id {
                    return broken(1, format!("obligation {} names definition {}, which graph {} does not have", ob.obligation_id, ob.definition_id, g.id));
                }
                if !inst.occurrences.contains_key(&ob.opening_occurrence_id) {
                    return broken(1, format!("obligation {} was opened by occurrence {}, which instance {} does not have", ob.obligation_id, ob.opening_occurrence_id, inst.instance_id));
                }
            }
            for a in inst.assertions.values() {
                if let Some(s) = a.supersedes.as_ref().filter(|s| !inst.assertions.contains_key(*s)) {
                    return broken(1, format!("assertion {} supersedes {s}, which instance {} does not have", a.assertion_id, inst.instance_id));
                }
            }
        }
        for r in self.outbox.values() {
            let Some(inst) = self.instances.get(&r.instance_id) else {
                return broken(1, format!("request {} names instance {}, which the domain does not have", r.request_id, r.instance_id));
            };
            if !r.occurrence_id.is_empty() && !inst.occurrences.contains_key(&r.occurrence_id) {
                return broken(1, format!("request {} names occurrence {}, which instance {} does not have", r.request_id, r.occurrence_id, r.instance_id));
            }
        }
        for (hold, (iid, _, _)) in &self.holds {
            if !self.instances.contains_key(iid) {
                return broken(1, format!("hold {hold} names instance {iid}, which the domain does not have"));
            }
        }
        for e in &self.journal {
            if e.instance_id == self.cfg.domain_id {
                continue;
            }
            let Some(inst) = self.instances.get(&e.instance_id) else {
                return broken(1, format!("journal event {} names instance {}, which the domain does not have", e.event_id, e.instance_id));
            };
            if let Some(o) = e.occurrence_id.as_deref().filter(|o| !o.is_empty() && !inst.occurrences.contains_key(*o)) {
                return broken(1, format!("journal event {} names occurrence {o}, which instance {} does not have", e.event_id, e.instance_id));
            }
        }

        // 2: Every terminal occurrence has exactly one terminal outcome or disposition: a resolved one a declared
        // outcome, any other a declared outcome or none, its status being its disposition; an occurrence in flight
        // none; and one terminal record each.
        for inst in self.instances.values() {
            let Some(g) = self.content.graphs.get(&inst.graph_id) else { continue };
            for o in inst.occurrences.values() {
                let declared = match g.nodes.get(&o.node_id) {
                    Some(node) => o.outcome_id.as_ref().map(|id| node.outcomes.iter().any(|d| d.id == *id)),
                    // Archived terminal occurrences preserve their historical outcome IDs (spec 27.4).
                    None if o.status.is_terminal() && arch.is_archived_node(&g.id, &o.node_id) => o.outcome_id.as_ref().map(|_| true),
                    None => o.outcome_id.as_ref().map(|_| false),
                };
                let ok = match (o.status.is_terminal(), declared) {
                    (false, None) => true,
                    (false, Some(_)) => false,
                    (true, Some(d)) => d,
                    (true, None) => o.status != OccurrenceStatus::Resolved,
                };
                if !ok {
                    return broken(2, format!("occurrence {} is {} with outcome {:?}", o.occurrence_id, o.status.as_str(), o.outcome_id));
                }
                if terminal_records.get(o.occurrence_id.as_str()).copied().unwrap_or(0) > 1 {
                    return broken(2, format!("occurrence {} ended more than once", o.occurrence_id));
                }
            }
        }

        // 3: Every active reservation has an authorized owner: an occurrence in flight that holds the key.
        for (key, owner) in self.reservations.iter() {
            let held = self.instances.values().filter_map(|i| i.occurrences.get(owner)).any(|o| !o.status.is_terminal() && o.exclusion_keys.contains(key));
            if !held {
                return broken(3, format!("reservation {key} names {owner}, which is not an occurrence in flight holding it"));
            }
        }

        // 4: Every committed external request has one correlation record and one immutable payload hash.
        let mut claimed: BTreeMap<&str, &str> = BTreeMap::new();
        for inst in self.instances.values() {
            for o in inst.occurrences.values() {
                for r in &o.request_ids {
                    if let Some(other) = claimed.insert(r, &o.occurrence_id) {
                        return broken(4, format!("request {r} is claimed by occurrences {other} and {}", o.occurrence_id));
                    }
                }
            }
        }
        for r in self.outbox.values() {
            let correlated = if r.occurrence_id.is_empty() { &r.instance_id } else { &r.occurrence_id };
            if r.correlation_id.is_empty() || r.correlation_id != *correlated {
                return broken(4, format!("request {} has correlation {:?}, not {correlated}", r.request_id, r.correlation_id));
            }
            if !r.occurrence_id.is_empty() && claimed.get(r.request_id.as_str()) != Some(&r.occurrence_id.as_str()) {
                return broken(4, format!("request {} is not the request of its occurrence {}", r.request_id, r.occurrence_id));
            }
            if r.payload_hash.is_empty() || r.payload_hash != json::hash(&r.parameters) {
                return broken(4, format!("request {}'s parameters do not have its payload hash", r.request_id));
            }
        }

        // 5: No required obligation is unresolved in a resolved graph, and every disposed obligation holds a permitted disposition.
        for inst in self.instances.values() {
            if inst.status == InstanceStatus::Resolved {
                if let Some(ob) = inst.obligations.values().find(|o| o.closure_required && !o.status.is_terminal()) {
                    return broken(5, format!("resolved instance {} still has required obligation {} {}", inst.instance_id, ob.obligation_id, ob.status.as_str()));
                }
            }
            if let Some(g) = self.content.graphs.get(&inst.graph_id) {
                for ob in inst.obligations.values() {
                    if let (Some(disp), Some(def)) = (&ob.disposition, g.obligations.get(&ob.definition_id)) {
                        if !def.permitted_dispositions.contains(disp) {
                            return broken(5, format!("obligation {} of instance {} holds unpermitted disposition {disp:?}", ob.obligation_id, inst.instance_id));
                        }
                        if let Some(expected) = g.obligation_disposition_states.get(&ob.definition_id).and_then(|m| m.get(disp)) {
                            if *expected != ob.status {
                                return broken(5, format!("obligation {} of instance {} has status {} for disposition {disp:?}, expected {}", ob.obligation_id, inst.instance_id, ob.status.as_str(), expected.as_str()));
                            }
                        }
                    }
                }
            }
        }

        // 6: Event sequences increase and causal references do not form cycles: every narrative cause is earlier.
        let mut prev_seq = 0u64;
        for (idx, ev) in self.journal.iter().enumerate() {
            let dense_ok = self.expired.journal_events_compacted > 0 || ev.sequence == idx as u64 + 1;
            if ev.sequence <= prev_seq || !dense_ok || ev.event_id != format!("cng:event:{}", ev.sequence) {
                return broken(6, format!("journal event {} at position {} has sequence {}", ev.event_id, idx + 1, ev.sequence));
            }
            prev_seq = ev.sequence;
            for c in &ev.cause_event_refs {
                if let Some(n) = c.strip_prefix("cng:event:").and_then(|x| x.parse::<u64>().ok()) {
                    if n >= ev.sequence {
                        return broken(6, format!("journal event {} names {c} as its cause, which is not earlier", ev.event_id));
                    }
                }
            }
        }

        // 7: Every saved binding satisfies its role, declared binding scope (occurrence, arc, instance), and
        // replacement history contract (spec 11, 30.1 inv 7).
        for inst in self.instances.values() {
            let Some(g) = self.content.graphs.get(&inst.graph_id) else { continue };
            for (rid, b) in &inst.bindings {
                let Some(def) = g.roles.get(rid) else {
                    let chained = b.replacement_history.windows(2).all(|w| w[0].1 == w[1].0);
                    if !chained || b.replacement_history.last().map_or(false, |(_, new, _, _)| *new != b.entities) {
                        return broken(7, format!("archived role {rid} of instance {} has inconsistent replacement history", inst.instance_id));
                    }
                    continue;
                };
                if def.binding_scope != BindingScope::Instance {
                    return broken(7, format!("role {rid} of instance {} has scope {}, not instance", inst.instance_id, def.binding_scope.as_str()));
                }
                let n = b.entities.len();
                if n < def.min_cardinality || n > def.max_cardinality {
                    return broken(7, format!("role {rid} of instance {} is bound to {n}, outside {}..={}", inst.instance_id, def.min_cardinality, def.max_cardinality));
                }
                if b.entities.iter().collect::<BTreeSet<_>>().len() != n {
                    return broken(7, format!("role {rid} of instance {} binds an entity twice", inst.instance_id));
                }
                for other in g.roles.values().filter(|r| r.id != *rid && (def.distinct_from.contains(&r.id) || r.distinct_from.contains(rid))) {
                    if let Some(e) = inst.bindings.get(&other.id).and_then(|ob| ob.entities.iter().find(|e| b.entities.contains(e))) {
                        return broken(7, format!("{e} is bound to both {rid} and {}, which must be distinct", other.id));
                    }
                }
                if !def.replacement_allowed && !b.replacement_history.is_empty() {
                    return broken(7, format!("role {rid} of instance {} forbids replacement and has {}", inst.instance_id, b.replacement_history.len()));
                }
                let chained = b.replacement_history.windows(2).all(|w| w[0].1 == w[1].0);
                if !chained || b.replacement_history.last().map_or(false, |(_, new, _, _)| *new != b.entities) {
                    return broken(7, format!("role {rid} of instance {} is bound to {:?}, which its replacement history does not lead to", inst.instance_id, b.entities));
                }
            }
            for (arc_id, arc_map) in &inst.arc_bindings {
                for (rid, b) in arc_map {
                    let Some(def) = g.roles.get(rid) else {
                        if !arch.is_archived_role(&g.id, rid) {
                            return broken(1, format!("instance {} arc {arc_id} binds unknown role {rid}", inst.instance_id));
                        }
                        continue;
                    };
                    if def.binding_scope != BindingScope::Arc {
                        return broken(7, format!("role {rid} in arc {arc_id} of instance {} has scope {}, not arc", inst.instance_id, def.binding_scope.as_str()));
                    }
                    let n = b.entities.len();
                    if n < def.min_cardinality || n > def.max_cardinality {
                        return broken(7, format!("arc role {rid} of instance {} arc {arc_id} is bound to {n}, outside {}..={}", inst.instance_id, def.min_cardinality, def.max_cardinality));
                    }
                    if b.entities.iter().collect::<BTreeSet<_>>().len() != n {
                        return broken(7, format!("arc role {rid} of instance {} arc {arc_id} binds an entity twice", inst.instance_id));
                    }
                    for other in g.roles.values().filter(|r| r.id != *rid && (def.distinct_from.contains(&r.id) || r.distinct_from.contains(rid))) {
                        let other_b = match other.binding_scope {
                            BindingScope::Arc => arc_map.get(&other.id),
                            BindingScope::Instance => inst.bindings.get(&other.id),
                            BindingScope::Occurrence => None,
                        };
                        if let Some(e) = other_b.and_then(|ob| ob.entities.iter().find(|e| b.entities.contains(e))) {
                            return broken(7, format!("{e} is bound to both {rid} and {} in arc {arc_id}, which must be distinct", other.id));
                        }
                    }
                    if !def.replacement_allowed && !b.replacement_history.is_empty() {
                        return broken(7, format!("arc role {rid} of instance {} arc {arc_id} forbids replacement", inst.instance_id));
                    }
                    let chained = b.replacement_history.windows(2).all(|w| w[0].1 == w[1].0);
                    if !chained || b.replacement_history.last().map_or(false, |(_, new, _, _)| *new != b.entities) {
                        return broken(7, format!("arc role {rid} of instance {} arc {arc_id} has inconsistent replacement history", inst.instance_id));
                    }
                }
            }
        }

        // 8: Narrative state changes arise from authorized commands or committed effects: each instance, occurrence,
        // ending, obligation, disposal, assertion and disclosure has the journal record the command or effect that
        // made it wrote (unless earlier journal records were compacted into a recorded diagnostic.journal_compacted summary).
        let journal_compacted = self.expired.journal_events_compacted > 0
            && self.journal.first().map_or(false, |e| e.event_type == JournalEventType::JournalCompacted.as_str());
        for inst in self.instances.values() {
            if journal_compacted {
                continue;
            }
            let iid = &inst.instance_id;
            if !recorded("graph.instantiated", iid)
                || (inst.status == InstanceStatus::Suspended && !recorded("graph.suspended", iid) && !recorded("diagnostic.cycle_detected", iid))
                || (inst.status == InstanceStatus::Resolved && !recorded("graph.resolved", iid))
                || (inst.status == InstanceStatus::Cancelled && !recorded("graph.cancelled", iid))
                || (inst.status == InstanceStatus::Failed && !recorded("graph.failed", iid))
            {
                return broken(8, format!("instance {iid} is {} with no record of the command or epoch that made it so", inst.status.as_str()));
            }
            for (rid, b) in &inst.bindings {
                let recorded_n = binding_replaced_counts.get(&format!("{iid}|{rid}")).copied().unwrap_or(0);
                if b.replacement_history.len() > recorded_n {
                    return broken(8, format!("role {rid} of instance {iid} has {} replacements but only {recorded_n} binding.replaced audit records", b.replacement_history.len()));
                }
            }
            for arc_map in inst.arc_bindings.values() {
                for (rid, b) in arc_map {
                    let recorded_n = binding_replaced_counts.get(&format!("{iid}|{rid}")).copied().unwrap_or(0);
                    if b.replacement_history.len() > recorded_n {
                        return broken(8, format!("arc role {rid} of instance {iid} has {} replacements but only {recorded_n} binding.replaced audit records", b.replacement_history.len()));
                    }
                }
            }
            if let Some(group) = inst.blocked_milestones.iter().find(|g| !recorded("graph.milestone_blocked", &format!("{iid}|{g}"))) {
                return broken(8, format!("instance {iid} has outcome group {group} blocked with no record of MILESTONE_BLOCKED"));
            }
            for o in inst.occurrences.values() {
                let id = &o.occurrence_id;
                if !recorded("node.selected", id) {
                    return broken(8, format!("occurrence {id} has no record of its selection"));
                }
                let ended = ["node.resolved", "node.expired", "node.invalidated", "node.failed", "node.cancelled"].iter().any(|t| recorded(t, id));
                if o.status.is_terminal() != ended {
                    return broken(8, format!("occurrence {id} is {} and its record says otherwise", o.status.as_str()));
                }
            }
            for ob in inst.obligations.values() {
                let id = &ob.obligation_id;
                if !recorded("obligation.opened", id) || (ob.status.is_terminal() && !recorded("obligation.disposed", id)) || (ob.status == ObligationStatus::Suspended && !recorded("obligation.suspended", id)) {
                    return broken(8, format!("obligation {id} is {} with no record of the effect or command that made it so", ob.status.as_str()));
                }
            }
            for a in inst.assertions.values() {
                if !recorded("assertion.established", &a.assertion_id) && !recorded("assertion.reinterpreted", &a.assertion_id) {
                    return broken(8, format!("assertion {} has no record of the effect that established it", a.assertion_id));
                }
            }
            for d in &inst.disclosures {
                if !recorded("disclosure.acknowledged", &d.disclosure_id) {
                    return broken(8, format!("disclosure {} has no record of its acknowledgment", d.disclosure_id));
                }
            }
        }

        // 9: A disclosure record has a matching acknowledgment: of a disclosure request of its instance, to its
        // audience, of its content, completed.
        for inst in self.instances.values() {
            for d in &inst.disclosures {
                let r = self.outbox.get(&d.request_id);
                let matches = r.map_or(false, |r| {
                    r.target_adapter == "disclosure"
                        && r.instance_id == inst.instance_id
                        && r.status == RequestStatus::Completed
                        && r.parameters.get("audience_id").and_then(Value::as_str) == Some(d.audience_id.as_str())
                        && r.parameters.get("content_ref").and_then(Value::as_str) == Some(d.content_ref.as_str())
                });
                if !d.acknowledged || !matches {
                    return broken(9, format!("disclosure {} has no matching acknowledged request {}", d.disclosure_id, d.request_id));
                }
            }
        }
        Ok(())
    }

    /// Invariant 10 (spec 30.1): "No provider mutation occurs through a query or evaluator." The world's frontier
    /// after an evaluation is the one before it.
    fn world_unchanged(world: &dyn WorldView, before: (Tick, u64, u64), during: &str) -> Result<()> {
        let after = (world.tick(), world.revision(), world.cursor());
        if after != before {
            return Err(NexusError::new(ErrorCode::Internal, format!("invariant 10: the world moved from {before:?} to {after:?} while OMEN {during}; a query or an evaluator changed it")));
        }
        Ok(())
    }

    pub fn close_domain(self) -> Value {
        Value::map([
            ("domain_id", self.cfg.domain_id.as_str().into()),
            ("tick", self.tick.into()),
            ("revision", (self.revision as i64).into()),
            ("state_hash", self.state_hash().as_str().into()),
        ])
    }
}

/// `checkpoint.export` and `checkpoint.restore` (NEXUS §8, §18): the same export, state hash and restore the
/// domain's own methods give, through the contract a composition sees.
impl nexus::Checkpoint for OmenDomain {
    fn state_hash(&self) -> String {
        OmenDomain::state_hash(self)
    }

    fn export_checkpoint(&self) -> Result<Value> {
        Ok(OmenDomain::export_checkpoint(self))
    }

    fn restore_checkpoint(&mut self, checkpoint: &Value) -> Result<()> {
        OmenDomain::restore_checkpoint(self, checkpoint)
    }
}

impl nexus::Provider for OmenDomain {
    fn describe(&self) -> nexus::ServiceDescriptor {
        let id = format!("omen:{}", self.cfg.domain_id);
        let mut d = nexus::ServiceDescriptor::new(&id, "omen", env!("CARGO_PKG_VERSION"));
        // Shared family names (NEXUS §7): what the narrative owns, whoever else is present.
        d.authority_scopes = [
            nexus::ownership::family::GRAPH_INSTANCES,
            nexus::ownership::family::BINDINGS,
            nexus::ownership::family::ASSERTIONS,
            nexus::ownership::family::OBLIGATIONS,
            nexus::ownership::family::DISCLOSURES,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // Advertised only when something is behind it: the domain speaks `nexus::Checkpoint`, export and restore.
        d.capabilities = [
            nexus::cap::STATE_QUERY,
            nexus::cap::HISTORY_READ,
            nexus::cap::ACTION_SUBMIT,
            nexus::cap::ACTION_STATUS,
            nexus::cap::CHECKPOINT_EXPORT,
            nexus::cap::CHECKPOINT_RESTORE,
            nexus::cap::BRANCH_CLONE,
            nexus::cap::NARRATIVE_EPOCH,
            nexus::cap::PRESENTATION_DISCLOSE,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        d
    }

    fn get_frontier(&self, _scope: &str) -> Result<nexus::Frontier> {
        Ok(nexus::Frontier {
            revision: nexus::Revision(format!("r{}", self.revision)),
            cursor: self.next_event_seq - 1,
            tick: self.tick,
        })
    }

    /// The domain's state as the observer may see it: all of it for an unrestricted observer, else the observer's
    /// projection (`observer_view`, AT-31).
    fn query_at(&self, frontier: Option<&nexus::Frontier>, _query: &Value, observer: &Observer) -> Result<nexus::provider::ProjectionPage> {
        let f = self.get_frontier("omen")?;
        if let Some(req_f) = frontier {
            if *req_f != f {
                return Err(NexusError::new(ErrorCode::StaleCursor, "historical frontier unavailable"));
            }
        }
        let state = if observer.unrestricted { self.canonical_state() } else { self.observer_view(observer) };
        Ok(nexus::provider::ProjectionPage { frontier: f, items: vec![state] })
    }

    /// The narrative journal (NEXUS §10), read through the contract (NEXUS §8).
    fn read_events(&self, scope: &str, after: nexus::Cursor, through: Option<nexus::Cursor>, filter: &nexus::EventFilter, observer: &Observer, limit: usize) -> Result<nexus::provider::EventPage> {
        if scope != nexus::journal::NARRATIVE {
            return Err(NexusError::new(ErrorCode::UnknownReference, format!("the domain keeps the {} journal, not {scope}", nexus::journal::NARRATIVE)));
        }
        let head = self.next_event_seq - 1;
        let through = through.unwrap_or(head);
        if after > head || through > head {
            return Err(NexusError::new(ErrorCode::StaleCursor, format!("cursor beyond the journal head {head}")));
        }
        let end = through.min(after.saturating_add(limit as u64));
        let slice: Vec<&NarrativeEvent> = self.journal.iter().filter(|e| e.sequence > after && e.sequence <= end).take(limit).collect();
        let next_cursor = slice.last().map_or(end, |e| e.sequence);
        let source = format!("omen:{}", self.cfg.domain_id);
        let events = slice
            .iter()
            .filter(|e| observer.may_read(&e.visibility))
            .map(|e| nexus::Event {
                event_id: e.event_id.clone(),
                source: source.clone(),
                sequence: e.sequence,
                tick: e.tick,
                event_type: e.event_type.clone(),
                actor_id: None,
                subject_ids: vec![e.instance_id.clone()],
                payload: e.payload.clone(),
                cause_event_ids: e.cause_event_refs.clone(),
                correlation_id: e.occurrence_id.clone(),
                visibility: e.visibility.clone(),
                schema_version: 1,
            })
            .filter(|e| filter.matches(e))
            .map(Into::into)
            .collect();
        Ok(nexus::provider::EventPage { events, next_cursor, frontier: self.get_frontier("omen")? })
    }

    fn submit(&mut self, intent: &nexus::Intent) -> Result<Receipt> {
        let domain_id = format!("omen:{}", self.cfg.domain_id);
        let expected_rev = intent
            .expected_revisions
            .get(&domain_id)
            .or_else(|| intent.expected_revisions.get(&self.cfg.domain_id))
            .map(String::as_str);
        self.submit_input_internal(
            &intent.operation_id,
            &intent.action_type,
            Some(intent.issuer_id.as_str()),
            expected_rev,
            Some(intent.execution_epoch),
            intent.parameters.clone(),
        )
    }

    fn status(&self, operation_id: &str) -> Result<Receipt> {
        self.input_receipts
            .get(operation_id)
            .map(|s| s.receipt.clone())
            .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown operation {operation_id}")))
    }
}

/// The suspension token an occurrence holds while its ambiguous outcome waits (spec 16.1, AT-19).
pub const AMBIGUOUS_OUTCOME: &str = "AMBIGUOUS_OUTCOME";
/// The suspension token an occurrence holds when its node's failure policy suspended it (spec 8, 16.3).
pub const FAILURE_POLICY_TOKEN: &str = "failure_policy";

/// The number of a domain id (`occurrence:12` is 12), for the order in which ids were allocated.

/// Why `entity` may not fill `role` for its type (spec 11: "A role definition shall specify entity type"; 11.1 step 4:
/// "Apply type, availability, and eligibility predicates"): the world says it is not of the role's type, or cannot say
/// (spec 9.1: "An unknown value shall not authorize a selection"). Only a world that declares it does not answer for
/// types (spec 20; rule 1) leaves the role to what it does answer, the entity's availability and the node's eligibility.
fn wrong_entity_type(world: &dyn WorldView, role: &crate::schema::RoleDef, entity: &str) -> Option<String> {
    use crate::provider::EntityTypeAnswer;
    match world.entity_type_answer(entity, &role.entity_type) {
        EntityTypeAnswer::Of | EntityTypeAnswer::NotAnswered => None,
        EntityTypeAnswer::NotOf => Some(format!("is of the wrong entity type; the role takes {}", role.entity_type)),
        EntityTypeAnswer::CannotSay => Some(format!("is of an entity type the world cannot say; the role takes {}", role.entity_type)),
    }
}

pub(crate) fn id_number(id: &str) -> u64 {
    id.rsplit(':').next().and_then(|n| n.parse().ok()).unwrap_or(u64::MAX)
}

