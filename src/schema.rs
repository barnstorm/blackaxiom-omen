//! Immutable graph, node, edge, role, constraint, obligation, and content-pack definitions (spec 7-17, 25).

use crate::logic::CondExpr;
use crate::state::{ObligationStatus, OccurrenceStatus};
use nexus::{json, QualifiedId, Tick, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Observe,
    WorldAction,
    HostTask,
    Disclose,
    Narrative,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeKind::Observe => "observe",
            NodeKind::WorldAction => "world_action",
            NodeKind::HostTask => "host_task",
            NodeKind::Disclose => "disclose",
            NodeKind::Narrative => "narrative",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ControlPolicy {
    Observational,
    Emergent,
    #[default]
    Hybrid,
    Directed,
    Scripted,
}

/// What a graph instance's open external requests do when the instance is suspended (spec 7.2: "Active requests
/// shall follow their configured suspension policy").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SuspensionPolicy {
    /// Leave pending and in-flight requests dispatchable while the instance is suspended (default).
    #[default]
    Continue,
    /// Hold pending requests back from dispatch (`NarrativeRunner::pending_requests`) until the instance resumes.
    Hold,
    /// Mark open non-terminal requests `cancel_requested` when the instance is suspended.
    Cancel,
}

impl SuspensionPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            SuspensionPolicy::Continue => "continue",
            SuspensionPolicy::Hold => "hold",
            SuspensionPolicy::Cancel => "cancel",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeKind {
    Requires,
    Enables,
    Excludes,
    Invalidates,
    Suspends,
    Resumes,
    Escalates,
    Resolves,
    Recontextualizes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleMode {
    Fixed(String),
    Context(String),
    Dynamic,
    Inherited { from_node: String, role_id: String },
    Collective,
}

/// What the narrative asks the world to refuse for whoever fills a role (spec 11.2: a narrative reservation does
/// not protect a world entity; the provider's own reservation does). The world holds the entity until the graph
/// instance ends or the role is given to someone else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleHold {
    /// World operations refused on the entity: core commands or content action ids, or `*`.
    pub refuses: Vec<String>,
    pub reason: String,
}

/// How long a role binding remains stable once resolved (spec 11: "Binding scopes are occurrence, arc, and
/// instance. A binding shall remain stable within its scope unless the replacement policy authorizes a change").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BindingScope {
    /// Resolved fresh for each occurrence; not stored on the instance or arc.
    Occurrence,
    /// Stable across all occurrences in the same arc of a graph instance.
    Arc,
    /// Stable across the whole graph instance (default).
    #[default]
    Instance,
}

impl BindingScope {
    pub fn as_str(self) -> &'static str {
        match self {
            BindingScope::Occurrence => "occurrence",
            BindingScope::Arc => "arc",
            BindingScope::Instance => "instance",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleDef {
    pub id: String,
    pub entity_type: String,
    pub mode: RoleMode,
    pub min_cardinality: usize,
    pub max_cardinality: usize,
    pub binding_scope: BindingScope,
    pub distinct_from: Vec<String>,
    pub require_available: bool,
    pub required_fact: Option<String>,
    pub replacement_allowed: bool,
    pub hold: Option<RoleHold>,
}

impl RoleDef {
    pub fn dynamic(id: &str, entity_type: &str) -> Self {
        RoleDef {
            id: id.into(),
            entity_type: entity_type.into(),
            mode: RoleMode::Dynamic,
            min_cardinality: 1,
            max_cardinality: 1,
            binding_scope: BindingScope::Instance,
            distinct_from: Vec::new(),
            require_available: true,
            required_fact: None,
            replacement_allowed: true,
            hold: None,
        }
    }
}

/// What a node's repeat limit counts for (spec 12.1: "Define a repeat key from the node ID, repeat scope, and
/// configured binding key").
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum RepeatScope {
    /// The whole graph instance, whoever fills the roles.
    #[default]
    Instance,
    /// Each entity bound to the named roles: once per person. With several roles, once for each way of filling them.
    Binding { roles: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepeatPolicy {
    pub scope: RepeatScope,
    pub max_count: u32,
    pub cooldown_ticks: Tick,
    pub count_on_select: bool,
}

impl Default for RepeatPolicy {
    fn default() -> Self {
        RepeatPolicy { scope: RepeatScope::Instance, max_count: 1, cooldown_ticks: 0, count_on_select: true }
    }
}

impl RepeatScope {
    /// The repeat key of a node for a binding set: the node id, or the node id and the key roles' entities in the
    /// order the scope names them. `None` when the scope is a binding's and the bindings are not known yet.
    pub fn key(&self, node_id: &str, bindings: Option<&BTreeMap<String, Vec<String>>>) -> Option<String> {
        match self {
            RepeatScope::Instance => Some(node_id.to_string()),
            RepeatScope::Binding { roles } => bindings.map(|b| {
                let mut key = node_id.to_string();
                for role in roles {
                    key.push('|');
                    key.push_str(role);
                    key.push('=');
                    key.push_str(&b.get(role).map(|ents| ents.join("+")).unwrap_or_default());
                }
                key
            }),
        }
    }
}

/// Whether a narrative assertion expresses a belief/interpretation or a verified world fact
/// (spec 18: "Distinguish an assertion of belief from an assertion of verified world fact").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AssertionKind {
    #[default]
    Belief,
    VerifiedWorldFact,
}

impl AssertionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AssertionKind::Belief => "belief",
            AssertionKind::VerifiedWorldFact => "verified_world_fact",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "belief" => Some(AssertionKind::Belief),
            "verified_world_fact" => Some(AssertionKind::VerifiedWorldFact),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NarrativeEffect {
    EstablishAssertion { proposition: String, perspective: String },
    EstablishAssertionDetailed { proposition: String, perspective: String, kind: AssertionKind, supporting_refs: Vec<String> },
    SupersedeAssertion { old_proposition: String, new_proposition: String, perspective: String },
    SupersedeAssertionDetailed { old_proposition: String, new_proposition: String, perspective: String, kind: AssertionKind, supporting_refs: Vec<String> },
    OpenObligation { obligation_def_id: String },
    DisposeObligation { obligation_def_id: String, disposition: String, terminal_status: ObligationStatus },
    RequestWorldAction { action_type: String, actor_role: Option<String>, parameters: Value },
    RequestHostTask { task_type: String, parameters: Value },
    RequestDisclosure { audience_id: String, content_ref: String, parameters: Value },
    RequestDisclosureDetailed {
        audience_id: String,
        content_ref: String,
        permitted_facts: Vec<String>,
        perspective: Option<String>,
        parameters: Value,
        ack_schema: Option<Value>,
    },
    AdjustUrgency { node_id: String, delta: i64 },
    SetGate { gate_id: String },
    /// Closes a gate again, so a recurring structure (an escalation that opens a fallback) can rearm.
    ClearGate { gate_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutcomeDef {
    pub id: String,
    pub when: CondExpr,
    /// Explicit evaluation order; if `None` and multiple match simultaneously -> `AMBIGUOUS_OUTCOME` (AT-19).
    pub order: Option<i64>,
    pub effects: Vec<NarrativeEffect>,
}

/// When an occurrence of a node is invalidated (spec 8: "invalidation | Condition expression and applicable
/// lifecycle states"; 12: "Invalidated | Required condition becomes impossible or invalidation rule succeeds"): the
/// condition, and the states of an occurrence it applies in. The rule is read in every epoch for each occurrence in
/// one of those states; only a true condition invalidates (spec 9.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidationRule {
    pub when: CondExpr,
    pub states: Vec<OccurrenceStatus>,
}

impl InvalidationRule {
    /// The states an occurrence can leave: the rule applies in all of them unless it names some.
    pub const ALL_STATES: [OccurrenceStatus; 3] = [OccurrenceStatus::Selected, OccurrenceStatus::Active, OccurrenceStatus::Suspended];

    pub fn new(when: CondExpr) -> Self {
        InvalidationRule { when, states: Self::ALL_STATES.to_vec() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeDef {
    pub id: String,
    pub arc_id: String,
    pub kind: NodeKind,
    pub roles: Vec<String>,
    pub eligibility: CondExpr,
    pub invalidation: Option<InvalidationRule>,
    pub policy: ControlPolicy,
    pub priority: i64,
    pub cost: i64,
    pub exclusion_keys: Vec<String>,
    pub repeat: RepeatPolicy,
    /// The logical deadline of an occurrence, in ticks after its selection (the occurrence is active in the epoch
    /// that selects it, so this is also after its activation), or after `timeout_after_event` (spec 12.2).
    pub timeout_ticks: Option<Tick>,
    /// The event the deadline counts from: the first event of this type committed at or after the occurrence's
    /// selection. No deadline until it is (spec 12.2: "Specify a deadline relative to selection, activation, or a
    /// named event").
    pub timeout_after_event: Option<String>,
    /// The disposition the deadline commits (spec 8: "timeout | Logical deadline and permitted disposition"): one of
    /// the node's outcomes, committed with its effects as the occurrence expires. With none the occurrence expires
    /// with no outcome.
    pub timeout_outcome: Option<String>,
    /// What a result that matches no outcome does (spec 8: "failure_policy | Retry, suspend, substitute, fail, or
    /// invalidate"; 16.1: "A result that matches no outcome shall use the configured default outcome or a defined
    /// failure policy").
    pub failure_policy: FailurePolicy,
    /// What a late result arriving after the request or occurrence reached a terminal state does (spec 16.2).
    /// Overrides graph and domain configuration when set.
    pub late_result_policy: Option<LateResultPolicy>,
    /// What this node's open requests do when its graph instance is suspended (spec 7.2). Inherits
    /// `GraphDef::suspension_policy` when `None`.
    pub suspension_policy: Option<SuspensionPolicy>,
    /// Explicitly declared node-level control policy (when set, overrides arc and graph default policies per spec 13).
    pub explicit_policy: Option<ControlPolicy>,
    /// Authored alternate disposition for a `ControlPolicy::Scripted` node when an external prerequisite cannot be
    /// satisfied (spec 13: "A scripted policy shall define an alternate disposition when an external prerequisite
    /// cannot be satisfied").
    pub alternate_disposition: Option<ScriptedAlternate>,
    pub start_effects: Vec<NarrativeEffect>,
    pub outcomes: Vec<OutcomeDef>,
    pub visibility_policy: String,
}

impl NodeDef {
    pub fn new(id: &str, arc_id: &str, kind: NodeKind) -> Self {
        NodeDef {
            id: id.into(),
            arc_id: arc_id.into(),
            kind,
            roles: Vec::new(),
            eligibility: CondExpr::Lit(crate::logic::TriBool::True),
            invalidation: None,
            policy: ControlPolicy::Hybrid,
            priority: 10,
            cost: 1,
            exclusion_keys: Vec::new(),
            repeat: RepeatPolicy::default(),
            timeout_ticks: None,
            timeout_after_event: None,
            timeout_outcome: None,
            failure_policy: FailurePolicy::Fail,
            late_result_policy: None,
            suspension_policy: None,
            explicit_policy: None,
            alternate_disposition: None,
            start_effects: Vec::new(),
            outcomes: Vec::new(),
            visibility_policy: crate::vocabulary::PUBLIC_POLICY.into(),
        }
    }
}

/// A node's failure policy (spec 8, 16.1, 16.3): what a finished request whose result matches no outcome does to
/// its occurrence.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum FailurePolicy {
    /// The occurrence fails, with no outcome; what it held is released.
    #[default]
    Fail,
    /// The same request is asked again under a new request id, up to `max_attempts` attempts in all; then it fails.
    Retry { max_attempts: u32 },
    /// The occurrence fails with this outcome of the node, and its effects (the "configured default outcome").
    Resolve { outcome: String },
    /// The occurrence is suspended, holding what it holds.
    Suspend,
    /// The occurrence is invalidated; what it held is released.
    Invalidate,
    /// Substitute an eligible replacement entity for a role and issue a new attempt (spec 8, 11).
    Substitute { role: String, max_substitutions: u32 },
}

impl FailurePolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            FailurePolicy::Fail => "fail",
            FailurePolicy::Retry { .. } => "retry",
            FailurePolicy::Resolve { .. } => "resolve",
            FailurePolicy::Suspend => "suspend",
            FailurePolicy::Invalidate => "invalidate",
            FailurePolicy::Substitute { .. } => "substitute",
        }
    }
}

/// Configurable disposition applied when a request result arrives after its request or occurrence is already
/// terminal (spec 16.2: "Late results shall remain in the causal journal. Apply the configured late-result
/// disposition; do not overwrite a terminal occurrence. A compensation is a new authorized action, not deletion
/// of the original event").
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum LateResultPolicy {
    /// Record `request.late_result` in the causal journal and change nothing else (default, AT-25).
    #[default]
    JournalOnly,
    /// Record `request.late_result` and activate a named gate so follow-up nodes can react without altering
    /// the terminal occurrence.
    SetGate { gate_id: String },
    /// Record `request.late_result` and establish a narrative assertion citing the late result event.
    EstablishAssertion { proposition: String, perspective: String },
    /// Record `request.late_result` and enqueue a new authorized compensating external request without deleting
    /// the original event or overwriting the terminal occurrence.
    Compensate { target_adapter: String, action_type: String, parameters: Value },
}

impl LateResultPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            LateResultPolicy::JournalOnly => "journal_only",
            LateResultPolicy::SetGate { .. } => "set_gate",
            LateResultPolicy::EstablishAssertion { .. } => "establish_assertion",
            LateResultPolicy::Compensate { .. } => "compensate",
        }
    }
}

/// The graph instances an edge relates (spec 10: "Edges shall identify ... instance scope"; spec 30 AT-42: "One
/// instance does not alter another except through declared shared scope").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EdgeScope {
    /// The source and the target are occurrences of the same graph instance (the default).
    #[default]
    Instance,
    /// The edge is a declared shared scope: a source occurrence in any instance of the graph definition acts on
    /// (or is read by) the target node of every live instance of it, and an `excludes` edge's key is one key for
    /// them all.
    Graph,
}

impl EdgeScope {
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeScope::Instance => "instance",
            EdgeScope::Graph => "graph",
        }
    }
}

/// Which occurrence of a repeated node an edge means (spec 10: "Use an explicit correlation rule for repeated nodes:
/// same binding key, latest matching occurrence, any matching occurrence, or a specified occurrence. Reject ambiguous
/// references").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingCorrelation {
    /// Any occurrence of the source (for an effect edge: every open occurrence of the target).
    Any,
    /// Only the latest occurrence of the source that has ended with an outcome counts, and it must match the edge's
    /// outcome filter (for an effect edge: only the latest open occurrence of the target).
    Latest,
    /// Only a source occurrence whose bindings of `roles` are those of the target's occurrence (for an effect edge:
    /// only open target occurrences bound as the source occurrence was). No roles named: every role both nodes have.
    SameBindingKey { roles: Vec<String> },
    /// The source's `ordinal`th occurrence (from 1, in selection order) in the scope (for an effect edge: the
    /// target's `ordinal`th occurrence, when it is still open).
    Occurrence { ordinal: u32 },
}

impl BindingCorrelation {
    pub fn as_str(&self) -> &'static str {
        match self {
            BindingCorrelation::Any => "any",
            BindingCorrelation::Latest => "latest",
            BindingCorrelation::SameBindingKey { .. } => "same_binding_key",
            BindingCorrelation::Occurrence { .. } => "occurrence",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeDef {
    pub id: String,
    pub source_node: String,
    pub target_node: String,
    pub source_outcome: Option<String>,
    pub kind: EdgeKind,
    /// The instances the edge relates (spec 10 "instance scope").
    pub instance_scope: EdgeScope,
    /// How the edge picks among the occurrences of a repeated node (spec 10 "binding correlation"); `None` when the
    /// content declares none, which reads as `any` and is refused where both ends can repeat (ambiguous).
    pub correlation: Option<BindingCorrelation>,
    /// What the edge names: the activation gate of `enables`, the suspension token of `suspends` and `resumes` (the
    /// target node's id when none), the obligation of `resolves`, the new proposition of `recontextualizes`.
    pub token: Option<String>,
    pub urgency_delta: i64,
    /// For `resolves`: the terminal state the disposition maps to (spec 17), `fulfilled` when none.
    pub obligation_status: Option<ObligationStatus>,
}

impl EdgeDef {
    /// The correlation the edge runs with: the one it declares, or `any`.
    pub fn effective_correlation(&self) -> &BindingCorrelation {
        self.correlation.as_ref().unwrap_or(&BindingCorrelation::Any)
    }

    /// The roles a `same_binding_key` correlation compares: the ones it names, or every role both ends have, in
    /// the source's order; empty for any other correlation.
    pub fn key_roles(&self, graph: &GraphDef) -> Vec<String> {
        match self.effective_correlation() {
            BindingCorrelation::SameBindingKey { roles } if !roles.is_empty() => roles.clone(),
            BindingCorrelation::SameBindingKey { .. } => match (graph.nodes.get(&self.source_node), graph.nodes.get(&self.target_node)) {
                (Some(s), Some(t)) => s.roles.iter().filter(|r| t.roles.contains(r)).cloned().collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }
}

impl EdgeKind {
    /// Whether the edge acts when a matching source outcome commits (spec 10: "Process effect edges once for each
    /// matching committed source occurrence"), as opposed to a dependency or an exclusion evaluated as a condition.
    pub fn is_effect(self) -> bool {
        matches!(self, EdgeKind::Invalidates | EdgeKind::Suspends | EdgeKind::Resumes | EdgeKind::Escalates | EdgeKind::Resolves | EdgeKind::Recontextualizes)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            EdgeKind::Requires => "requires",
            EdgeKind::Enables => "enables",
            EdgeKind::Excludes => "excludes",
            EdgeKind::Invalidates => "invalidates",
            EdgeKind::Suspends => "suspends",
            EdgeKind::Resumes => "resumes",
            EdgeKind::Escalates => "escalates",
            EdgeKind::Resolves => "resolves",
            EdgeKind::Recontextualizes => "recontextualizes",
        }
    }
}

impl EdgeDef {
    /// The suspension token of a `suspends` or `resumes` edge, or the gate of an `enables` edge: its token, or the
    /// target node's id.
    pub fn token_or_target(&self) -> &str {
        self.token.as_deref().unwrap_or(&self.target_node)
    }
}

/// Authored alternate disposition for a `Scripted` node when its external prerequisite is unsatisfied (spec 13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptedAlternate {
    /// Commit the named alternate outcome of the node (and its effects).
    Outcome { outcome: String },
    /// Activate a fallback gate so downstream authored nodes can take over.
    SetGate { gate_id: String },
    /// Fail the graph instance cleanly.
    Fail,
}

/// Scope of a narrative constraint (spec 14: "Scope may be node, arc, instance, or shared narrative domain").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConstraintScope {
    Node,
    Arc,
    #[default]
    Instance,
    Domain,
}

impl ConstraintScope {
    pub fn as_str(self) -> &'static str {
        match self {
            ConstraintScope::Node => "node",
            ConstraintScope::Arc => "arc",
            ConstraintScope::Instance => "instance",
            ConstraintScope::Domain => "domain",
        }
    }
}

/// Lifecycle phase at which a constraint is evaluated (spec 14: "Evaluation phases include candidate, selection,
/// request, outcome, and completion").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConstraintPhase {
    #[default]
    Candidate,
    Selection,
    Request,
    Outcome,
    Completion,
}

impl ConstraintPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            ConstraintPhase::Candidate => "candidate",
            ConstraintPhase::Selection => "selection",
            ConstraintPhase::Request => "request",
            ConstraintPhase::Outcome => "outcome",
            ConstraintPhase::Completion => "completion",
        }
    }
}

/// Severity of a narrative constraint (spec 14: hard, soft, informational).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConstraintSeverity {
    #[default]
    Hard,
    Soft,
    Informational,
}

impl ConstraintSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            ConstraintSeverity::Hard => "hard",
            ConstraintSeverity::Soft => "soft",
            ConstraintSeverity::Informational => "informational",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstraintDef {
    pub id: String,
    pub scope: ConstraintScope,
    pub evaluation_phase: ConstraintPhase,
    pub severity: ConstraintSeverity,
    pub target_node: Option<String>,
    pub target_arc: Option<String>,
    pub condition: CondExpr,
    /// True = hard prohibition (cannot be overridden by score, AT-14); kept in sync with `severity`.
    pub hard: bool,
    pub soft_penalty: i64,
    pub reason_code: String,
    /// Optional expiry logical tick: once `tick >= expires_at_tick`, the constraint no longer applies (spec 14).
    pub expires_at_tick: Option<Tick>,
}

impl Default for ConstraintDef {
    fn default() -> Self {
        ConstraintDef {
            id: String::new(),
            scope: ConstraintScope::Instance,
            evaluation_phase: ConstraintPhase::Candidate,
            severity: ConstraintSeverity::Hard,
            target_node: None,
            target_arc: None,
            condition: CondExpr::Lit(crate::logic::TriBool::False),
            hard: true,
            soft_penalty: 0,
            reason_code: "CONSTRAINT_BLOCKED".into(),
            expires_at_tick: None,
        }
    }
}

impl ConstraintDef {
    pub fn effective_severity(&self) -> ConstraintSeverity {
        if self.severity == ConstraintSeverity::Informational {
            ConstraintSeverity::Informational
        } else if self.hard && self.severity == ConstraintSeverity::Hard {
            ConstraintSeverity::Hard
        } else if !self.hard {
            ConstraintSeverity::Soft
        } else {
            self.severity
        }
    }

    pub fn is_active_at(&self, tick: Tick) -> bool {
        self.expires_at_tick.map_or(true, |exp| tick < exp)
    }

    pub fn applies_to(&self, node_id: Option<&str>, arc_id: Option<&str>) -> bool {
        match self.scope {
            ConstraintScope::Node => match (&self.target_node, node_id) {
                (Some(t), Some(n)) => t == n,
                (None, _) => true,
                (Some(_), None) => false,
            },
            ConstraintScope::Arc => match (&self.target_arc, arc_id) {
                (Some(t), Some(a)) => t == a,
                (None, _) => true,
                (Some(_), None) => false,
            },
            ConstraintScope::Instance | ConstraintScope::Domain => match (&self.target_node, node_id) {
                (Some(t), Some(n)) => t == n,
                (Some(_), None) => false,
                (None, _) => true,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscalationStep {
    pub id: String,
    pub after_ticks: Tick,
    pub urgency_delta: i64,
    pub target_node: Option<String>,
    pub activate_gate: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObligationDef {
    pub id: String,
    pub open_on: String,
    pub permitted_dispositions: Vec<String>,
    pub deadline_ticks: Tick,
    pub escalation: Vec<EscalationStep>,
    pub closure_required: bool,
}

/// What the deadline of an obligation does when its definition says so (spec 17: "An expired deadline shall
/// trigger escalation or a declared disposition; it shall not silently close an obligation"): the disposition the
/// obligation takes, one of its permitted dispositions, and the terminal state that disposition maps to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadlineDisposition {
    pub disposition: String,
    pub status: ObligationStatus,
}

/// Declarative resolution condition for an obligation (spec 17: "Each obligation shall contain ... resolution
/// conditions"). When `when` evaluates true for an open obligation, it takes `disposition` and terminal `status`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObligationResolutionCondition {
    pub disposition: String,
    pub status: ObligationStatus,
    pub when: CondExpr,
}

/// What a terminal outcome group counts (spec 7.1: "Each group shall specify its minimum and maximum accepted outcome
/// count, eligible member outcomes, and resolution scope").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ResolutionScope {
    /// The outcomes the instance's own occurrences ended with (the default).
    #[default]
    Instance,
    /// The outcomes counted separately in each arc a member node belongs to: every such arc must be in range.
    Arc,
    /// The outcomes of every instance of the graph definition: a shared scope.
    Graph,
}

impl ResolutionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            ResolutionScope::Instance => "instance",
            ResolutionScope::Arc => "arc",
            ResolutionScope::Graph => "graph",
        }
    }
}

/// What the engine does when no permitted resolution of a required outcome group is left (spec 13: "A required
/// milestone shall define acceptable resolutions, a deadline or evaluation boundary, and a fallback policy. If no
/// permitted resolution is available, record `MILESTONE_BLOCKED`. Do not manufacture a world event"). The block is
/// always recorded; the fallback says what else follows.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum MilestoneFallback {
    /// Record the block and leave the instance running (a host or an administrative input decides).
    #[default]
    Record,
    /// Record the block and activate this gate, so authored fallback nodes (an `enables` edge, a gate condition)
    /// can take over.
    SetGate { gate_id: String },
    /// Record the block and fail the instance (spec 7.2: `failed`): its open developments are invalidated.
    Fail,
}

impl MilestoneFallback {
    pub fn as_str(&self) -> &'static str {
        match self {
            MilestoneFallback::Record => "record",
            MilestoneFallback::SetGate { .. } => "set_gate",
            MilestoneFallback::Fail => "fail",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutcomeGroupDef {
    pub id: String,
    pub min_count: usize,
    pub max_count: usize,
    pub member_outcomes: Vec<(String, String)>, // (node_id, outcome_id)
    pub resolution_scope: ResolutionScope,
    /// Optional deadline / evaluation boundary in logical ticks from instance creation (spec 13: "A required
    /// milestone shall define acceptable resolutions, a deadline or evaluation boundary, and a fallback policy").
    pub deadline_ticks: Option<Tick>,
    pub fallback: MilestoneFallback,
}

/// Declarative graph-level activation trigger (OM-01.T1–T3; spec 7.2, 9.3, 12.1).
/// Evaluates committed world events or conditions to instantiate a graph with extracted context bindings,
/// subject to eligibility, role constraints, deduplication, repeat policy, cooldown, priority, and budget.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphTrigger {
    pub id: String,
    pub event_type: Option<String>,
    pub condition: Option<CondExpr>,
    /// Context key -> source in the triggering event: `"$subject"`, `"$actor"`, `"$event_id"`, or a payload field name.
    pub context_map: BTreeMap<String, String>,
    pub max_instances: Option<u32>,
    pub cooldown_ticks: Tick,
    /// Context keys forming the deduplication / repeat / cooldown key.
    pub dedup_key: Vec<String>,
    pub priority: i64,
}

#[derive(Clone, Debug)]
pub struct GraphDef {
    pub id: String,
    pub version: u32,
    pub arcs: Vec<String>,
    pub roles: BTreeMap<String, RoleDef>,
    pub nodes: BTreeMap<String, NodeDef>,
    pub edges: Vec<EdgeDef>,
    pub constraints: Vec<ConstraintDef>,
    pub obligations: BTreeMap<String, ObligationDef>,
    pub outcome_groups: Vec<OutcomeGroupDef>,
    pub default_policy: ControlPolicy,
    /// Arc-level control policies (spec 13: "Apply policy at graph, arc, and node level. The most specific explicit policy applies").
    pub arc_policies: BTreeMap<String, ControlPolicy>,
    /// Graph-level fallback when conflicting hard constraints reject an operation (spec 14).
    pub constraint_fallback: MilestoneFallback,
    /// Graph-level default disposition for open requests when an instance is suspended (spec 7.2).
    pub suspension_policy: SuspensionPolicy,
    /// Graph-level default disposition for late request results (spec 16.2). Overrides domain configuration.
    pub late_result_policy: Option<LateResultPolicy>,
    /// Whether the scheduler may use a demonstrably valid assignment from a partial binding search when the
    /// search limit is hit (spec 11.1: "The scheduler may use a valid assignment from a partial search only
    /// when the graph explicitly permits it"). False by default (AT-12).
    pub allow_partial_binding_search: bool,
    pub completion_condition: CondExpr,
    pub activation_triggers: Vec<GraphTrigger>,
    /// Obligation definition id -> what its deadline does, for the obligations that declare it
    /// (`"deadline_disposition"` in an obligation's data). An obligation not here stays open past its deadline.
    pub deadline_dispositions: BTreeMap<String, DeadlineDisposition>,
    /// Obligation definition id -> its priority (`"priority"` in an obligation's data; spec 17: "Each obligation
    /// shall contain ... priority"), for the obligations that declare one; zero for the others. An obligation record
    /// takes it when it opens.
    pub obligation_priorities: BTreeMap<String, i64>,
    /// Obligation definition id -> declarative resolution conditions evaluated each epoch (spec 17).
    pub obligation_resolution_conditions: BTreeMap<String, Vec<ObligationResolutionCondition>>,
    /// Obligation definition id -> optional authored mapping of each permitted disposition to its terminal status (spec 17).
    pub obligation_disposition_states: BTreeMap<String, BTreeMap<String, ObligationStatus>>,
}

impl GraphDef {
    pub fn new(id: &str, version: u32) -> Self {
        GraphDef {
            id: id.into(),
            version,
            arcs: Vec::new(),
            roles: BTreeMap::new(),
            nodes: BTreeMap::new(),
            edges: Vec::new(),
            constraints: Vec::new(),
            obligations: BTreeMap::new(),
            outcome_groups: Vec::new(),
            default_policy: ControlPolicy::Hybrid,
            arc_policies: BTreeMap::new(),
            constraint_fallback: MilestoneFallback::Record,
            suspension_policy: SuspensionPolicy::Continue,
            late_result_policy: None,
            allow_partial_binding_search: false,
            completion_condition: CondExpr::AllObligationsDisposed,
            activation_triggers: Vec::new(),
            deadline_dispositions: BTreeMap::new(),
            obligation_priorities: BTreeMap::new(),
            obligation_resolution_conditions: BTreeMap::new(),
            obligation_disposition_states: BTreeMap::new(),
        }
    }

    pub fn add_role(&mut self, r: RoleDef) {
        self.roles.insert(r.id.clone(), r);
    }

    pub fn add_node(&mut self, n: NodeDef) {
        self.nodes.insert(n.id.clone(), n);
    }

    pub fn add_edge(&mut self, e: EdgeDef) {
        self.edges.push(e);
    }

    pub fn add_obligation(&mut self, o: ObligationDef) {
        self.obligations.insert(o.id.clone(), o);
    }

    pub fn add_constraint(&mut self, c: ConstraintDef) {
        self.constraints.push(c);
    }

    /// Most specific explicit control policy for `node` (spec 13: node > arc > graph default).
    pub fn effective_policy(&self, node: &NodeDef) -> ControlPolicy {
        if let Some(p) = node.explicit_policy {
            return p;
        }
        if node.policy != ControlPolicy::Hybrid {
            return node.policy;
        }
        if let Some(&arc_pol) = self.arc_policies.get(&node.arc_id) {
            return arc_pol;
        }
        self.default_policy
    }
}

/// Versioned content pack containing graphs and required provider capabilities (spec 7).
#[derive(Clone, Debug)]
pub struct ContentPack {
    pub pack_id: String,
    pub version: String,
    /// Declared content schema version (spec 7). Omitted version defaults to 1 (approved SPECIFICATION.md 1.0);
    /// version 2 runs as experimental (proposed `omen_addendum_01.md`).
    pub schema_version: i64,
    pub required_capabilities: BTreeSet<String>,
    pub graphs: BTreeMap<String, GraphDef>,
}

impl ContentPack {
    pub fn new(pack_id: &str, version: &str) -> Self {
        ContentPack {
            pack_id: pack_id.into(),
            version: version.into(),
            schema_version: 1,
            required_capabilities: BTreeSet::new(),
            graphs: BTreeMap::new(),
        }
    }

    /// True when this pack declares an experimental content schema version (version 2 from proposed
    /// `omen_addendum_01.md`).
    pub fn is_experimental(&self) -> bool {
        self.schema_version >= 2
    }

    pub fn add_graph(&mut self, g: GraphDef) {
        self.graphs.insert(g.id.clone(), g);
    }

    /// Stable canonical manifest hash over pack metadata, required capabilities, and graph definitions (AT-01).
    pub fn manifest_hash(&self) -> String {
        let mut g_list = Vec::new();
        for (gid, g) in &self.graphs {
            let nodes: Vec<Value> = g.nodes.keys().map(|k| k.as_str().into()).collect();
            let edges: Vec<Value> = g.edges.iter().map(|e| e.id.as_str().into()).collect();
            let mut gm = BTreeMap::new();
            gm.insert("id".into(), gid.as_str().into());
            gm.insert("version".into(), (g.version as i64).into());
            gm.insert("nodes".into(), Value::List(nodes));
            gm.insert("edges".into(), Value::List(edges));
            if !g.activation_triggers.is_empty() {
                gm.insert(
                    "activation_triggers".into(),
                    Value::List(g.activation_triggers.iter().map(|t| t.id.as_str().into()).collect()),
                );
            }
            if !g.deadline_dispositions.is_empty() {
                let declared = g.deadline_dispositions.iter().map(|(oid, d)| Value::List(vec![oid.as_str().into(), d.disposition.as_str().into(), d.status.as_str().into()]));
                gm.insert("deadline_dispositions".into(), Value::List(declared.collect()));
            }
            // The whole definition, not its ids alone: content that changes a node, an edge, a role, an obligation
            // or a condition is other content (AT-01, AT-40). The derived form of the definition is deterministic
            // (ordered maps throughout); a canonical serialisation of content would be the better input.
            gm.insert("definition".into(), json::sha256_hex(format!("{g:?}").as_bytes()).as_str().into());
            g_list.push(Value::Map(gm.into()));
        }
        let v = Value::map([
            ("pack_id", self.pack_id.as_str().into()),
            ("version", self.version.as_str().into()),
            ("required_capabilities", Value::List(self.required_capabilities.iter().map(|c| c.as_str().into()).collect())),
            ("graphs", Value::List(g_list)),
        ]);
        json::hash(&v)
    }

    pub fn is_valid_id(id: &str) -> bool {
        QualifiedId::parse(id).is_ok()
    }
}

/// Configurable operational and retention limits (spec 28: "Define configurable limits for nodes per graph,
/// concurrent instances, active occurrences, predicate depth, binding combinations, requests per epoch, causal depth,
/// retained trace size, event page size, and total work per epoch. Return a diagnostic and a continuation token when a
/// runtime limit is reached. Reject definitions that exceed static limits."; spec 23: "Record truncation when a diagnostic
/// budget limits alternatives. Keep sufficient committed inputs, configuration, and random state to reproduce decisions
/// even when optional detailed traces are compacted").
///
/// Zero means no limit. The defaults keep what the engine always did: no static limit, the epoch's work limit
/// (
/// `DomainConfig::max_occurrences_per_epoch`) as the limit on active occurrences per epoch, and whole traces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetentionLimits {
    /// Static: the most nodes a graph may have.
    pub max_nodes_per_graph: usize,
    /// Static: the most a condition may nest (a leaf is depth 1).
    pub max_predicate_depth: usize,
    /// Static: an upper bound on the assignments a node's roles may need enumerated.
    pub max_binding_combinations: usize,
    /// Static: the longest chain of `requires`/`enables` edges.
    pub max_causal_depth: usize,
    /// Runtime: instances that may be running, created or suspended at once.
    pub max_concurrent_instances: usize,
    /// Runtime: occurrences in flight (selected, active or suspended) at once, domain-wide.
    pub max_active_occurrences: usize,
    /// Runtime: external requests one epoch may create.
    pub max_requests_per_epoch: usize,
    /// Runtime: node candidates one epoch may evaluate.
    pub max_total_work_per_epoch: usize,
    /// Retention: selection explanations kept (the oldest are expired first).
    pub max_selection_traces: usize,
    /// Retention: activation decisions kept.
    pub max_activation_trace: usize,
    /// Retention: journal events kept in full before the oldest are compacted into one summary record. Causal
    /// references into the compacted range resolve to that record.
    pub max_journal_events: usize,
    /// Retention: full records of taken (consumed) events an instance keeps; the ids stay recorded under their
    /// consumption scopes, which are the causal references (spec 9.3).
    pub max_consumed_event_records: usize,
    /// How many events one page of the world's journal holds.
    pub event_page_size: usize,
}

impl Default for RetentionLimits {
    fn default() -> Self {
        RetentionLimits {
            max_nodes_per_graph: 0,
            max_predicate_depth: 0,
            max_binding_combinations: 0,
            max_causal_depth: 0,
            max_concurrent_instances: 0,
            max_active_occurrences: 0,
            max_requests_per_epoch: 0,
            max_total_work_per_epoch: 0,
            max_selection_traces: 0,
            max_activation_trace: 0,
            max_journal_events: 0,
            max_consumed_event_records: 0,
            event_page_size: 4096,
        }
    }
}
/// (spec 27.4: "Map removed definitions to archived definitions or explicit replacement rules";
/// spec 30.1 invariant 1: "Every runtime reference resolves or has an explicit archived reference policy").
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArchivedReferencePolicy {
    /// Prior content manifest hashes accepted for migration into this domain's content pack.
    /// Empty means only exact content-hash matches are accepted (AT-40).
    pub accepted_content_hashes: BTreeSet<String>,
    /// Removed graph IDs retained as archived historical graphs (terminal/historical state remains readable).
    pub archived_graphs: BTreeSet<String>,
    /// Explicit replacement rules for renamed/moved graphs: `old_graph_id -> new_graph_id`.
    pub graph_replacements: BTreeMap<String, String>,
    /// Removed node IDs per graph archived for historical terminal occurrences.
    pub archived_nodes: BTreeMap<String, BTreeSet<String>>,
    /// Explicit replacement rules for renamed/moved nodes: `(graph_id, old_node_id) -> new_node_id`.
    pub node_replacements: BTreeMap<(String, String), String>,
    /// Removed role IDs per graph archived for historical bindings.
    pub archived_roles: BTreeMap<String, BTreeSet<String>>,
    /// Explicit replacement rules for renamed/moved roles: `(graph_id, old_role_id) -> new_role_id`.
    pub role_replacements: BTreeMap<(String, String), String>,
    /// Removed obligation definition IDs per graph archived for historical terminal obligations.
    pub archived_obligations: BTreeMap<String, BTreeSet<String>>,
    /// Explicit replacement rules for renamed/moved obligations: `(graph_id, old_ob_id) -> new_ob_id`.
    pub obligation_replacements: BTreeMap<(String, String), String>,
}

impl ArchivedReferencePolicy {
    pub fn is_archived_graph(&self, graph_id: &str) -> bool {
        self.archived_graphs.contains(graph_id)
    }

    pub fn is_archived_node(&self, graph_id: &str, node_id: &str) -> bool {
        self.archived_nodes.get(graph_id).map_or(false, |s| s.contains(node_id))
    }

    pub fn is_archived_role(&self, graph_id: &str, role_id: &str) -> bool {
        self.archived_roles.get(graph_id).map_or(false, |s| s.contains(role_id))
    }

    pub fn is_archived_obligation(&self, graph_id: &str, ob_id: &str) -> bool {
        self.archived_obligations.get(graph_id).map_or(false, |s| s.contains(ob_id))
    }
}
