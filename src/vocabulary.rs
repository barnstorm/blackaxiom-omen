//! OMEN and the shared vocabulary (NEXUS specification 15; authoring guidance section 6, AA-020 to AA-028).
//!
//! Three things, and no more:
//!
//! - the names OMEN defines itself, as a `nexus::Vocabulary` any program can read as a symbol file
//!   ([`builtin_vocabulary`]);
//! - every shared name a content pack uses, with its kind and where it is used ([`ContentPack::references`]);
//! - a check of those uses against a vocabulary ([`ContentPack::check_vocabulary`]).
//!
//! OMEN looks names up in the vocabulary it is given. It does not look in another part's records, and it does
//! not need a vocabulary to load or run a pack.
//!
//! The catalogs below are the one place OMEN's own names are written. The domain takes its input types and its
//! journal event types from them, so the vocabulary cannot list a name the engine does not use, or miss one it
//! does.

use crate::logic::CondExpr;
use crate::schema::{ContentPack, GraphDef, NarrativeEffect, NodeDef, RoleDef};
use crate::state::{ObligationStatus, RequestStatus};
use nexus::{ErrorCode, NexusError, Reference, Result, Symbol, SymbolKind, Value, Vocabulary};

/// The owner of every name OMEN defines.
pub const OWNER: &str = "omen:core";
/// The version of the owner: this crate's.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The visibility a node has when it names none, and that the domain's own journal events have. Its meaning is
/// NEXUS's (`nexus::Observer::may_read`: every observer may read it).
pub const PUBLIC_POLICY: &str = nexus::provider::PUBLIC_POLICY;

/// The request a `request_disclosure` effect makes of the disclosure adapter.
pub const DISCLOSE: &str = "core:disclose";

/// The world operations a role's hold asks for (specification 11.2: "use the provider's authorized reservation
/// operation"). The world owns and defines them; OMEN only uses the names.
pub const PLACE_HOLD: &str = "core:place_hold";
pub const RELEASE_HOLD: &str = "core:release_hold";

/// The inputs a domain accepts through `OmenDomain::submit_input` (specification 22.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InputType {
    RecordRequestDispatched,
    RecordRequestAck,
    RecordTaskResult,
    AcknowledgeDisclosure,
    DisposeObligation,
    /// Holds an open obligation (specification 17: obligation state `suspended`).
    SuspendObligation,
    /// Takes an obligation out of suspension.
    ResumeObligation,
    SuspendInstance,
    ResumeInstance,
    CancelInstance,
    CancelOccurrence,
    ReplaceBinding,
    /// Starts a graph instance, with the context its context roles read (specification 7.2, 22.1).
    InstantiateGraph,
    /// Ingests an authorized external event through the gateway in durable gateway sequence (specification 22.1, 19.2).
    IngestExternalEvent,
}

impl InputType {
    pub const ALL: [InputType; 14] = [
        InputType::RecordRequestDispatched,
        InputType::RecordRequestAck,
        InputType::RecordTaskResult,
        InputType::AcknowledgeDisclosure,
        InputType::DisposeObligation,
        InputType::SuspendObligation,
        InputType::ResumeObligation,
        InputType::SuspendInstance,
        InputType::ResumeInstance,
        InputType::CancelInstance,
        InputType::CancelOccurrence,
        InputType::ReplaceBinding,
        InputType::InstantiateGraph,
        InputType::IngestExternalEvent,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            InputType::RecordRequestDispatched => "core:record_request_dispatched",
            InputType::RecordRequestAck => "core:record_request_ack",
            InputType::RecordTaskResult => "core:record_task_result",
            InputType::AcknowledgeDisclosure => "core:acknowledge_disclosure",
            InputType::DisposeObligation => "core:dispose_obligation",
            InputType::SuspendObligation => "core:suspend_obligation",
            InputType::ResumeObligation => "core:resume_obligation",
            InputType::SuspendInstance => "core:suspend_instance",
            InputType::ResumeInstance => "core:resume_instance",
            InputType::CancelInstance => "core:cancel_instance",
            InputType::CancelOccurrence => "core:cancel_occurrence",
            InputType::ReplaceBinding => "core:replace_binding",
            InputType::InstantiateGraph => "core:instantiate_graph",
            InputType::IngestExternalEvent => "core:ingest_external_event",
        }
    }

    pub fn parse(s: &str) -> Option<InputType> {
        InputType::ALL.into_iter().find(|t| t.as_str() == s)
    }

    fn label(self) -> &'static str {
        match self {
            InputType::RecordRequestDispatched => "A request was dispatched to its receiver",
            InputType::RecordRequestAck => "A request was received and is not finished",
            InputType::RecordTaskResult => "How a request ended",
            InputType::AcknowledgeDisclosure => "The audience was shown what a disclosure request asked for",
            InputType::DisposeObligation => "Dispose of an open obligation by authority",
            InputType::SuspendObligation => "Suspend an open obligation: its deadline and escalations wait",
            InputType::ResumeObligation => "Take a suspended obligation out of suspension",
            InputType::SuspendInstance => "Suspend a graph instance",
            InputType::ResumeInstance => "Resume a suspended graph instance",
            InputType::CancelInstance => "Cancel a graph instance and its open developments",
            InputType::CancelOccurrence => "Cancel an active or suspended occurrence",
            InputType::ReplaceBinding => "Give a role to another entity",
            InputType::InstantiateGraph => "Start a graph instance, with the context its context roles read",
            InputType::IngestExternalEvent => "Ingest an external event through the gateway in durable gateway sequence",
        }
    }

    /// What the payload holds, as the domain reads it.
    fn parameters(self) -> Vec<Value> {
        let request = || field("request_id", "string", true);
        let instance = || field("instance_id", "string", true);
        match self {
            InputType::RecordRequestDispatched | InputType::RecordRequestAck => vec![request()],
            InputType::AcknowledgeDisclosure => vec![request(), field("acknowledgment", "any", false)],
            InputType::RecordTaskResult => vec![
                request(),
                one_of(
                    field("status", "string", true),
                    &[RequestStatus::Completed.as_str(), RequestStatus::Failed.as_str(), RequestStatus::Cancelled.as_str(), RequestStatus::Expired.as_str()],
                ),
                field("result", "any", false),
            ],
            InputType::DisposeObligation => vec![
                instance(),
                field("obligation_def_id", "string", true),
                field("disposition", "string", true),
                one_of(
                    field("status", "string", true),
                    &[ObligationStatus::Fulfilled.as_str(), ObligationStatus::Broken.as_str(), ObligationStatus::Waived.as_str(), ObligationStatus::Invalidated.as_str()],
                ),
            ],
            InputType::SuspendObligation | InputType::ResumeObligation => vec![instance(), field("obligation_def_id", "string", true)],
            InputType::SuspendInstance | InputType::ResumeInstance => vec![instance()],
            InputType::CancelInstance => vec![instance(), field("reason", "string", false)],
            InputType::CancelOccurrence => vec![instance(), field("occurrence_id", "string", true), field("reason", "string", false)],
            InputType::ReplaceBinding => vec![instance(), field("role_id", "string", true), field("entity_id", "entity", true), field("cause", "string", false)],
            InputType::InstantiateGraph => vec![field("graph_id", "string", true), field("context", "map", false)],
            InputType::IngestExternalEvent => vec![
                field("event_type", "string", true),
                field("event_id", "string", false),
                field("source", "string", false),
                field("world_id", "string", false),
                field("actor_id", "string", false),
                field("subject_ids", "list", false),
                field("payload", "any", false),
                field("visibility", "string", false),
                field("tick", "int", false),
            ],
        }
    }
}

/// The types of event in a domain's narrative journal (specification 23).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JournalEventType {
    GraphInstantiated,
    GraphSuspended,
    GraphResumed,
    GraphResolved,
    GraphCancelled,
    /// A graph instance failed: a required outcome group had no permitted resolution left and its fallback was to fail
    /// (specification 7.2, 13).
    GraphFailed,
    /// No permitted resolution was left for a required outcome group (specification 13: `MILESTONE_BLOCKED`).
    GraphMilestoneBlocked,
    NodeSelected,
    NodeResolved,
    NodeExpired,
    NodeInvalidated,
    NodeCancelled,
    NodeSuspended,
    NodeResumed,
    /// A finished request matched no outcome and its node's failure policy failed the occurrence.
    NodeFailed,
    EdgeProcessed,
    OutcomeAmbiguous,
    ObligationOpened,
    ObligationEscalated,
    ObligationDeadlineExpired,
    ObligationDisposed,
    ObligationSuspended,
    ObligationResumed,
    AssertionEstablished,
    AssertionReinterpreted,
    DisclosureAcknowledged,
    RequestLateResult,
    /// A failed request was asked again under a new request id, its node's failure policy allowing it.
    RequestRetried,
    BindingReplaced,
    RoleHoldRequested,
    RoleHoldReleased,
    HoldResult,
    CycleDetected,
    /// Records the §19.2 frontier merge order (world events in provider sequence, then host inputs in gateway sequence, then deadlines).
    EpochMerged,
    EpochResumed,
    EpochRestarted,
    /// A configured runtime limit was reached (spec 28); the payload names the limit.
    LimitReached,
    /// Retained journal events were compacted (spec 23, 28); written where the events were.
    JournalCompacted,
    /// Runtime control policy or node kind blocked an external request (spec 8.1, 13, 21.2).
    PolicyBlocked,
    /// An informational constraint held and emitted a diagnostic without blocking (spec 14).
    ConstraintDiagnostic,
    /// Two or more hard constraints conflicted on an operation (spec 14).
    ConstraintConflict,
    /// A scripted node took its authored alternate disposition when an external prerequisite was unsatisfied (spec 13).
    ScriptedAlternate,
}

impl JournalEventType {
    pub const ALL: [JournalEventType; 42] = [
        JournalEventType::GraphInstantiated,
        JournalEventType::GraphSuspended,
        JournalEventType::GraphResumed,
        JournalEventType::GraphResolved,
        JournalEventType::GraphCancelled,
        JournalEventType::GraphFailed,
        JournalEventType::GraphMilestoneBlocked,
        JournalEventType::NodeSelected,
        JournalEventType::NodeResolved,
        JournalEventType::NodeExpired,
        JournalEventType::NodeInvalidated,
        JournalEventType::NodeCancelled,
        JournalEventType::NodeSuspended,
        JournalEventType::NodeResumed,
        JournalEventType::NodeFailed,
        JournalEventType::EdgeProcessed,
        JournalEventType::OutcomeAmbiguous,
        JournalEventType::ObligationOpened,
        JournalEventType::ObligationEscalated,
        JournalEventType::ObligationDeadlineExpired,
        JournalEventType::ObligationDisposed,
        JournalEventType::ObligationSuspended,
        JournalEventType::ObligationResumed,
        JournalEventType::AssertionEstablished,
        JournalEventType::AssertionReinterpreted,
        JournalEventType::DisclosureAcknowledged,
        JournalEventType::RequestLateResult,
        JournalEventType::RequestRetried,
        JournalEventType::BindingReplaced,
        JournalEventType::RoleHoldRequested,
        JournalEventType::RoleHoldReleased,
        JournalEventType::HoldResult,
        JournalEventType::CycleDetected,
        JournalEventType::EpochMerged,
        JournalEventType::EpochResumed,
        JournalEventType::EpochRestarted,
        JournalEventType::LimitReached,
        JournalEventType::JournalCompacted,
        JournalEventType::PolicyBlocked,
        JournalEventType::ConstraintDiagnostic,
        JournalEventType::ConstraintConflict,
        JournalEventType::ScriptedAlternate,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            JournalEventType::GraphInstantiated => "graph.instantiated",
            JournalEventType::GraphSuspended => "graph.suspended",
            JournalEventType::GraphResumed => "graph.resumed",
            JournalEventType::GraphResolved => "graph.resolved",
            JournalEventType::GraphCancelled => "graph.cancelled",
            JournalEventType::GraphFailed => "graph.failed",
            JournalEventType::GraphMilestoneBlocked => "graph.milestone_blocked",
            JournalEventType::NodeSelected => "node.selected",
            JournalEventType::NodeResolved => "node.resolved",
            JournalEventType::NodeExpired => "node.expired",
            JournalEventType::NodeInvalidated => "node.invalidated",
            JournalEventType::NodeCancelled => "node.cancelled",
            JournalEventType::NodeSuspended => "node.suspended",
            JournalEventType::NodeResumed => "node.resumed",
            JournalEventType::NodeFailed => "node.failed",
            JournalEventType::EdgeProcessed => "edge.processed",
            JournalEventType::OutcomeAmbiguous => "outcome.ambiguous",
            JournalEventType::ObligationOpened => "obligation.opened",
            JournalEventType::ObligationEscalated => "obligation.escalated",
            JournalEventType::ObligationDeadlineExpired => "obligation.deadline_expired",
            JournalEventType::ObligationDisposed => "obligation.disposed",
            JournalEventType::ObligationSuspended => "obligation.suspended",
            JournalEventType::ObligationResumed => "obligation.resumed",
            JournalEventType::AssertionEstablished => "assertion.established",
            JournalEventType::AssertionReinterpreted => "assertion.reinterpreted",
            JournalEventType::DisclosureAcknowledged => "disclosure.acknowledged",
            JournalEventType::RequestLateResult => "request.late_result",
            JournalEventType::RequestRetried => "request.retried",
            JournalEventType::BindingReplaced => "binding.replaced",
            JournalEventType::RoleHoldRequested => "role.hold_requested",
            JournalEventType::RoleHoldReleased => "role.hold_released",
            JournalEventType::HoldResult => "hold.result",
            JournalEventType::CycleDetected => "diagnostic.cycle_detected",
            JournalEventType::EpochMerged => "epoch.merged",
            JournalEventType::EpochResumed => "epoch.resumed",
            JournalEventType::EpochRestarted => "epoch.restarted",
            JournalEventType::LimitReached => "diagnostic.limit_reached",
            JournalEventType::JournalCompacted => "diagnostic.journal_compacted",
            JournalEventType::PolicyBlocked => "policy.blocked",
            JournalEventType::ConstraintDiagnostic => "constraint.diagnostic",
            JournalEventType::ConstraintConflict => "constraint.conflict",
            JournalEventType::ScriptedAlternate => "scripted.alternate",
        }
    }

    pub fn parse(s: &str) -> Option<JournalEventType> {
        JournalEventType::ALL.into_iter().find(|t| t.as_str() == s)
    }

    fn label(self) -> &'static str {
        match self {
            JournalEventType::GraphInstantiated => "A graph instance was created",
            JournalEventType::GraphSuspended => "A graph instance was suspended by authority",
            JournalEventType::GraphResumed => "A suspended graph instance was resumed by authority",
            JournalEventType::GraphResolved => "A graph instance reached its resolution",
            JournalEventType::GraphCancelled => "A graph instance was cancelled by authority",
            JournalEventType::GraphFailed => "A graph instance failed: a required outcome group could no longer be resolved",
            JournalEventType::GraphMilestoneBlocked => "No permitted resolution is left for a required outcome group (MILESTONE_BLOCKED)",
            JournalEventType::NodeSelected => "A development was selected",
            JournalEventType::NodeResolved => "A development ended with a named outcome",
            JournalEventType::NodeExpired => "A development passed its deadline",
            JournalEventType::NodeInvalidated => "A development was ended by its invalidation rule or an invalidates edge",
            JournalEventType::NodeCancelled => "A development was cancelled by authority",
            JournalEventType::NodeSuspended => "A development was suspended by a suspends edge",
            JournalEventType::NodeResumed => "A development's last suspension token was removed and it is active again",
            JournalEventType::NodeFailed => "A development's request finished with a result no outcome matched, and it failed",
            JournalEventType::EdgeProcessed => "An effect edge acted on a committed source outcome, once",
            JournalEventType::OutcomeAmbiguous => "Several outcomes matched and none was committed",
            JournalEventType::ObligationOpened => "An obligation was opened",
            JournalEventType::ObligationEscalated => "An open obligation passed an escalation step",
            JournalEventType::ObligationDeadlineExpired => "An open obligation passed its deadline",
            JournalEventType::ObligationDisposed => "An obligation was disposed of, by a command, an effect, an edge or its deadline",
            JournalEventType::ObligationSuspended => "An open obligation was suspended: its deadline and escalations wait",
            JournalEventType::ObligationResumed => "A suspended obligation was taken out of suspension",
            JournalEventType::AssertionEstablished => "A narrative assertion was established",
            JournalEventType::AssertionReinterpreted => "A narrative assertion replaced an earlier one",
            JournalEventType::DisclosureAcknowledged => "The audience was shown a disclosure",
            JournalEventType::RequestLateResult => "A result arrived for a request that had already ended",
            JournalEventType::RequestRetried => "A request that failed was asked again under a new request id",
            JournalEventType::BindingReplaced => "A role binding was replaced by authority or substitution policy",
            JournalEventType::RoleHoldRequested => "The world was asked to hold whoever fills a role",
            JournalEventType::RoleHoldReleased => "The world was asked to release a role's hold",
            JournalEventType::HoldResult => "The world answered a request about a role's hold",
            JournalEventType::CycleDetected => "A reaction chain repeated a state within one tick and was stopped",
            JournalEventType::EpochMerged => "At one frontier, world events (provider sequence) were merged with host inputs (gateway sequence) before deadline evaluation",
            JournalEventType::EpochResumed => "An epoch resumed the work an earlier epoch's limit left, at the same frontier",
            JournalEventType::EpochRestarted => "The work an earlier epoch's limit left was restarted at a newer frontier",
            JournalEventType::LimitReached => "A configured runtime limit was reached and work was left for a later epoch",
            JournalEventType::JournalCompacted => "Retained journal events before this point were compacted into a summary",
            JournalEventType::PolicyBlocked => "An external request was blocked by control policy, observational profile, or node kind",
            JournalEventType::ConstraintDiagnostic => "An informational constraint held and recorded a diagnostic without blocking",
            JournalEventType::ConstraintConflict => "Conflicting hard constraints rejected an operation and applied the configured fallback",
            JournalEventType::ScriptedAlternate => "A scripted node applied its authored alternate disposition for an unsatisfied prerequisite",
        }
    }

    /// What the event's payload carries. The instance, node and occurrence it concerns are in the event record
    /// itself, not in the payload.
    fn fields(self) -> Vec<Value> {
        let text = |name: &'static str| carried(name, "string");
        match self {
            JournalEventType::GraphInstantiated | JournalEventType::GraphResolved => vec![text("graph_id")],
            JournalEventType::GraphSuspended => vec![text("graph_id"), text("issuer_id"), text("suspension_policy")],
            JournalEventType::GraphResumed => vec![text("graph_id"), text("issuer_id")],
            JournalEventType::BindingReplaced => vec![text("role_id"), text("arc_id"), carried("old_entities", "list"), carried("new_entities", "list"), text("cause"), text("issuer_id")],
            JournalEventType::GraphCancelled | JournalEventType::GraphFailed => vec![text("graph_id"), text("reason")],
            JournalEventType::GraphMilestoneBlocked => vec![text("group_id"), text("code"), carried("count", "int"), carried("min_count", "int"), carried("max_count", "int"), text("arc_id"), text("fallback")],
            JournalEventType::NodeSelected => vec![carried("score", "int")],
            JournalEventType::NodeResolved => vec![text("outcome")],
            JournalEventType::NodeExpired => vec![text("occurrence_id"), carried("deadline_tick", "int"), text("outcome")],
            JournalEventType::NodeInvalidated => vec![text("occurrence_id"), carried("condition", "list"), text("edge_id")],
            JournalEventType::NodeCancelled => vec![text("occurrence_id"), text("reason")],
            JournalEventType::NodeSuspended | JournalEventType::NodeResumed => vec![text("occurrence_id"), text("token")],
            JournalEventType::EdgeProcessed => vec![text("edge_id"), text("kind"), text("source_occurrence_id"), text("target_node"), text("source_instance_id")],
            JournalEventType::OutcomeAmbiguous => vec![text("code")],
            JournalEventType::ObligationOpened => vec![text("obligation_id")],
            JournalEventType::ObligationEscalated => vec![text("obligation_id"), text("step")],
            JournalEventType::ObligationDeadlineExpired => vec![text("obligation_id"), carried("deadline_tick", "int"), text("disposition"), carried("escalations", "list")],
            JournalEventType::ObligationDisposed => vec![text("obligation_id"), text("disposition")],
            JournalEventType::ObligationSuspended | JournalEventType::ObligationResumed => vec![text("obligation_id")],
            JournalEventType::AssertionEstablished => vec![text("assertion_id"), text("proposition")],
            JournalEventType::AssertionReinterpreted => vec![text("assertion_id")],
            JournalEventType::DisclosureAcknowledged => vec![text("disclosure_id"), text("audience_id")],
            JournalEventType::RequestLateResult => vec![text("request_id"), text("status"), text("disposition"), text("compensation_request_id")],
            JournalEventType::RequestRetried => vec![text("request_id"), text("previous_request_id"), carried("attempt", "int")],
            JournalEventType::NodeFailed => vec![text("occurrence_id"), text("request_id"), text("status")],
            JournalEventType::RoleHoldRequested | JournalEventType::RoleHoldReleased => vec![text("role"), carried("entity", "entity"), text("hold")],
            JournalEventType::HoldResult => vec![text("request_id"), text("status")],
            JournalEventType::CycleDetected => vec![text("reason")],
            JournalEventType::EpochMerged => vec![
                text("merge_rule"),
                carried("world_event_sequences", "list"),
                carried("gateway_input_sequences", "list"),
                carried("deadlines_after_inputs", "bool"),
            ],
            JournalEventType::EpochResumed => vec![text("token")],
            JournalEventType::EpochRestarted => vec![
                text("token"),
                carried("from_tick", "int"),
                carried("from_revision", "int"),
                carried("from_cursor", "int"),
                carried("to_tick", "int"),
                carried("to_revision", "int"),
                carried("to_cursor", "int"),
                text("reason"),
            ],
            JournalEventType::LimitReached => vec![text("limit"), carried("count", "int"), carried("maximum", "int")],
            JournalEventType::JournalCompacted => vec![carried("events_compacted", "int"), carried("through_sequence", "int")],
            JournalEventType::PolicyBlocked => vec![text("reason"), text("policy"), text("action_type")],
            JournalEventType::ConstraintDiagnostic => vec![text("constraint_id"), text("phase"), text("scope"), text("reason_code"), text("target")],
            JournalEventType::ConstraintConflict => vec![carried("constraints", "list"), carried("reason_codes", "list"), text("phase"), text("target"), text("fallback")],
            JournalEventType::ScriptedAlternate => vec![text("disposition"), text("reason")],
        }
    }
}

/// A parameter of an action: its name, the type of its value, and whether the action needs it.
fn field(name: &'static str, ty: &'static str, required: bool) -> Value {
    Value::map([("name", name.into()), ("type", ty.into()), ("required", required.into())])
}

/// A field an event's payload carries.
fn carried(name: &'static str, ty: &'static str) -> Value {
    Value::map([("name", name.into()), ("type", ty.into())])
}

/// A parameter whose value is one of a closed set.
fn one_of(field: Value, values: &[&str]) -> Value {
    let Value::Map(mut m) = field else { return field };
    m.insert("values".into(), Value::List(values.iter().map(|v| (*v).into()).collect()));
    Value::Map(m)
}

/// Every name OMEN itself defines that content, a host or another part may use: the inputs a domain accepts
/// and the disclosure request it makes (`action`), the types of event in its journal (`event`), and the
/// visibility it gives by default (`observer_policy`). Owner `omen:core`, version this crate's.
///
/// OMEN defines no entity type, attribute, fact, relationship, resource or unit: those are the world's.
pub fn builtin_vocabulary() -> Vocabulary {
    let mut symbols = Vec::new();
    for t in InputType::ALL {
        let definition = Value::map([("role", "input".into()), ("parameters", Value::List(t.parameters()))]);
        symbols.push((SymbolKind::Action, t.as_str(), definition, t.label()));
    }
    let disclose = Value::map([
        ("role", "request".into()),
        ("adapter", "disclosure".into()),
        ("parameters", Value::List(vec![
            field("audience_id", "string", true),
            field("content_ref", "string", true),
            field("data", "any", true),
            field("permitted_facts", "list", false),
            field("perspective", "string", false),
            field("ack_schema", "map", false),
        ])),
    ]);
    symbols.push((SymbolKind::Action, DISCLOSE, disclose, "Show the audience what a development discloses"));
    for t in JournalEventType::ALL {
        symbols.push((SymbolKind::Event, t.as_str(), Value::map([("fields", Value::List(t.fields()))]), t.label()));
    }
    // `public` observer_policy is owned by NEXUS (`nexus::builtin_vocabulary()`).

    let mut v = Vocabulary::new();
    for (kind, id, definition, label) in symbols {
        let symbol = Symbol::new(kind, id, OWNER, VERSION, definition).expect("a built-in name is a well-formed symbol").with_label(label);
        v.define(symbol).expect("the built-in names do not collide");
    }
    v
}

/// The uses of shared names in one definition, in the order they are met, each listed once.
struct Uses {
    at: String,
    found: Vec<Reference>,
}

impl Uses {
    fn at(at: String) -> Uses {
        Uses { at, found: Vec::new() }
    }

    fn name(&mut self, kind: SymbolKind, id: &str) {
        let r = Reference::new(kind, id, &self.at);
        if !self.found.contains(&r) {
            self.found.push(r);
        }
    }

    /// A condition names world events, world facts, what an observer knows, relationship dimensions and
    /// attributes. Everything else in it is the narrative's own (roles, nodes, outcomes, gates, obligations,
    /// assertions), an audience or a piece of content the host owns, or a number.
    fn condition(&mut self, c: &CondExpr) {
        match c {
            CondExpr::All(args) | CondExpr::Any(args) => args.iter().for_each(|a| self.condition(a)),
            CondExpr::Not(inner) => self.condition(inner),
            CondExpr::EntityAttrEquals { key, .. } => self.name(SymbolKind::Attribute, key),
            CondExpr::RelationshipAtLeast { dimension, .. } => self.name(SymbolKind::Relationship, dimension),
            CondExpr::ObserverKnows { fact_id, .. } => self.name(SymbolKind::Predicate, fact_id),
            CondExpr::WorldFactEquals { key, .. } => self.name(SymbolKind::Predicate, key),
            CondExpr::EventOccurred { event_type }
            | CondExpr::EventMatched { event_type, .. }
            | CondExpr::EventWithin { event_type, .. } => self.name(SymbolKind::Event, event_type),
            CondExpr::Lit(_)
            | CondExpr::EntityAvailable { .. }
            | CondExpr::NodeOutcomeIs { .. }
            | CondExpr::GateActive { .. }
            | CondExpr::ObligationIs { .. }
            | CondExpr::LatestObligationIs { .. }
            | CondExpr::AllObligationsDisposed
            | CondExpr::HasAssertion { .. }
            | CondExpr::AudienceDisclosed { .. }
            | CondExpr::TickAtLeast(_)
            | CondExpr::RequestResultIs { .. } => {}
        }
    }

    /// An effect names the action it asks the world or the host for. A disclosure is asked for under OMEN's own
    /// name. The rest change only narrative state.
    fn effect(&mut self, e: &NarrativeEffect) {
        match e {
            NarrativeEffect::RequestWorldAction { action_type, .. } => self.name(SymbolKind::Action, action_type),
            NarrativeEffect::RequestHostTask { task_type, .. } => self.name(SymbolKind::Action, task_type),
            NarrativeEffect::RequestDisclosure { .. } | NarrativeEffect::RequestDisclosureDetailed { .. } => self.name(SymbolKind::Action, DISCLOSE),
            NarrativeEffect::EstablishAssertion { .. }
            | NarrativeEffect::EstablishAssertionDetailed { .. }
            | NarrativeEffect::SupersedeAssertion { .. }
            | NarrativeEffect::SupersedeAssertionDetailed { .. }
            | NarrativeEffect::OpenObligation { .. }
            | NarrativeEffect::DisposeObligation { .. }
            | NarrativeEffect::AdjustUrgency { .. }
            | NarrativeEffect::SetGate { .. }
            | NarrativeEffect::ClearGate { .. } => {}
        }
    }

    fn role(&mut self, r: &RoleDef) {
        self.name(SymbolKind::EntityType, &r.entity_type);
        // What whoever fills the role must know: the same question a `knows` condition asks.
        if let Some(fact) = &r.required_fact {
            self.name(SymbolKind::Predicate, fact);
        }
        if let Some(hold) = &r.hold {
            // `*` refuses every operation and names none.
            for op in hold.refuses.iter().filter(|op| op.as_str() != "*") {
                self.name(SymbolKind::Action, op);
            }
            self.name(SymbolKind::Action, PLACE_HOLD);
            self.name(SymbolKind::Action, RELEASE_HOLD);
        }
    }

    fn node(&mut self, n: &NodeDef) {
        self.condition(&n.eligibility);
        if let Some(rule) = &n.invalidation {
            self.condition(&rule.when);
        }
        // A deadline counted from a world event names the event.
        if let Some(event_type) = &n.timeout_after_event {
            self.name(SymbolKind::Event, event_type);
        }
        n.start_effects.iter().for_each(|e| self.effect(e));
        for o in &n.outcomes {
            self.condition(&o.when);
            o.effects.iter().for_each(|e| self.effect(e));
        }
        if let Some(crate::schema::LateResultPolicy::Compensate { target_adapter, action_type, .. }) = &n.late_result_policy {
            if matches!(target_adapter.as_str(), "world" | "host") {
                self.name(SymbolKind::Action, action_type);
            }
        }
        self.name(SymbolKind::ObserverPolicy, &n.visibility_policy);
    }
}

impl GraphDef {
    /// Every use of a shared name in this graph, with its kind and where it is: `graphs/<graph id>` for the
    /// completion condition, then `graphs/<graph id>/roles/<role id>`, `graphs/<graph id>/nodes/<node id>` and
    /// `graphs/<graph id>/constraints/<constraint id>`, each in the graph's own order. A name used several times
    /// in one definition is listed once for it.
    ///
    /// Listed: entity types (roles), attributes, relationship dimensions, world facts and what an observer knows
    /// (`predicate`), world events (conditions), the actions asked of the world and the host (effects, and what a
    /// role's hold asks and refuses), and visibility (`observer_policy`).
    ///
    /// Not listed, because they are not shared symbols: the narrative's own names (graphs, arcs, roles, nodes,
    /// outcomes, edges, gates, obligations, dispositions, assertions, exclusion keys, reason codes), the
    /// identifiers of individual entities and audiences, references to content the host owns, context keys, and
    /// the values and parameters passed along with a request.
    pub fn references(&self) -> Vec<Reference> {
        let graph = format!("graphs/{}", self.id);
        let mut out = Vec::new();
        let mut uses = Uses::at(graph.clone());
        uses.condition(&self.completion_condition);
        out.append(&mut uses.found);
        for r in self.roles.values() {
            let mut uses = Uses::at(format!("{graph}/roles/{}", r.id));
            uses.role(r);
            out.append(&mut uses.found);
        }
        for n in self.nodes.values() {
            let mut uses = Uses::at(format!("{graph}/nodes/{}", n.id));
            uses.node(n);
            out.append(&mut uses.found);
        }
        for c in &self.constraints {
            let mut uses = Uses::at(format!("{graph}/constraints/{}", c.id));
            uses.condition(&c.condition);
            out.append(&mut uses.found);
        }
        for (oid, rcs) in &self.obligation_resolution_conditions {
            let mut uses = Uses::at(format!("{graph}/obligations/{oid}"));
            for rc in rcs {
                uses.condition(&rc.when);
            }
            out.append(&mut uses.found);
        }
        for t in &self.activation_triggers {
            let mut uses = Uses::at(format!("{graph}/activation_triggers/{}", t.id));
            if let Some(et) = &t.event_type {
                uses.name(SymbolKind::Event, et);
            }
            if let Some(cond) = &t.condition {
                uses.condition(cond);
            }
            out.append(&mut uses.found);
        }
        out
    }
}

impl ContentPack {
    /// Every use of a shared name in the pack: each graph's, in graph id order. See [`GraphDef::references`].
    pub fn references(&self) -> Vec<Reference> {
        self.graphs.values().flat_map(GraphDef::references).collect()
    }

    /// Checks every shared name the pack uses against `vocabulary`, and only against it: to have OMEN's own
    /// names resolve, the vocabulary must hold [`builtin_vocabulary`]'s symbols too.
    ///
    /// Fails with `UNKNOWN_REFERENCE` when a use names nothing. The error's details are
    /// `{"pack_id": .., "unresolved": [{"kind": .., "id": .., "at": ..}, ..]}`, every such use in the pack's order.
    pub fn check_vocabulary(&self, vocabulary: &Vocabulary) -> Result<()> {
        let unresolved = vocabulary.check(&self.references());
        if unresolved.is_empty() {
            return Ok(());
        }
        let named: Vec<String> = unresolved.iter().map(|r| format!("{} {} at {}", r.kind.as_str(), r.id, r.at)).collect();
        let message = format!("content pack {} uses {} name(s) the vocabulary does not define: {}", self.pack_id, unresolved.len(), named.join("; "));
        let details = Value::map([("pack_id", self.pack_id.as_str().into()), ("unresolved", Value::List(unresolved.iter().map(Reference::to_value).collect()))]);
        Err(NexusError::new(ErrorCode::UnknownReference, message).with_details(details))
    }
}
