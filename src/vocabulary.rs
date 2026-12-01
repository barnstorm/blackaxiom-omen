//! OMEN and the shared vocabulary (NEXUS specification 15; authoring guidance section 6, AA-020 to AA-028).
//!
//! The names OMEN defines itself, as a `nexus::Vocabulary` any program can read as a symbol file
//! ([`builtin_vocabulary`]).
//!
//! The catalogs below are the one place OMEN's own names are written. The domain takes its input types and its
//! journal event types from them, so the vocabulary cannot list a name the engine does not use, or miss one it
//! does.

use crate::state::{ObligationStatus, RequestStatus};
use nexus::{Symbol, SymbolKind, Value, Vocabulary};

/// The owner of every name OMEN defines.
pub const OWNER: &str = "omen:core";
/// The version of the owner: this crate's.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The visibility a node has when it names none, and that the domain's own journal events have. Its meaning is
/// NEXUS's (`nexus::Observer::may_read`: every observer may read it).
pub const PUBLIC_POLICY: &str = "public";

/// The request a `request_disclosure` effect makes of the disclosure adapter.
pub const DISCLOSE: &str = "core:disclose";

/// The world operations a role's hold asks for (specification 11.2: "use the provider's authorized reservation
/// operation"). The world owns and defines them; OMEN only uses the names.
pub const PLACE_HOLD: &str = "core:place_hold";
pub const RELEASE_HOLD: &str = "core:release_hold";

/// The inputs a domain accepts through `OmenDomain::submit_input` (specification 22.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InputType {
    RecordRequestAck,
    RecordTaskResult,
    AcknowledgeDisclosure,
    DisposeObligation,
    SuspendInstance,
    ResumeInstance,
    ReplaceBinding,
}

impl InputType {
    pub const ALL: [InputType; 7] = [
        InputType::RecordRequestAck,
        InputType::RecordTaskResult,
        InputType::AcknowledgeDisclosure,
        InputType::DisposeObligation,
        InputType::SuspendInstance,
        InputType::ResumeInstance,
        InputType::ReplaceBinding,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            InputType::RecordRequestAck => "core:record_request_ack",
            InputType::RecordTaskResult => "core:record_task_result",
            InputType::AcknowledgeDisclosure => "core:acknowledge_disclosure",
            InputType::DisposeObligation => "core:dispose_obligation",
            InputType::SuspendInstance => "core:suspend_instance",
            InputType::ResumeInstance => "core:resume_instance",
            InputType::ReplaceBinding => "core:replace_binding",
        }
    }

    pub fn parse(s: &str) -> Option<InputType> {
        InputType::ALL.into_iter().find(|t| t.as_str() == s)
    }

    fn label(self) -> &'static str {
        match self {
            InputType::RecordRequestAck => "A request was received and is not finished",
            InputType::RecordTaskResult => "How a request ended",
            InputType::AcknowledgeDisclosure => "The audience was shown what a disclosure request asked for",
            InputType::DisposeObligation => "Dispose of an open obligation by authority",
            InputType::SuspendInstance => "Suspend a graph instance",
            InputType::ResumeInstance => "Resume a suspended graph instance",
            InputType::ReplaceBinding => "Give a role to another entity",
        }
    }

    /// What the payload holds, as the domain reads it.
    fn parameters(self) -> Vec<Value> {
        let request = || field("request_id", "string", true);
        let instance = || field("instance_id", "string", true);
        match self {
            InputType::RecordRequestAck | InputType::AcknowledgeDisclosure => vec![request()],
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
            InputType::SuspendInstance | InputType::ResumeInstance => vec![instance()],
            InputType::ReplaceBinding => vec![instance(), field("role_id", "string", true), field("entity_id", "entity", true), field("cause", "string", false)],
        }
    }
}

/// The types of event in a domain's narrative journal (specification 23).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JournalEventType {
    GraphInstantiated,
    GraphResolved,
    NodeSelected,
    NodeResolved,
    NodeExpired,
    OutcomeAmbiguous,
    ObligationOpened,
    ObligationEscalated,
    ObligationDisposed,
    AssertionEstablished,
    AssertionReinterpreted,
    DisclosureAcknowledged,
    RequestLateResult,
    RoleHoldRequested,
    RoleHoldReleased,
    HoldResult,
    CycleDetected,
}

impl JournalEventType {
    pub const ALL: [JournalEventType; 17] = [
        JournalEventType::GraphInstantiated,
        JournalEventType::GraphResolved,
        JournalEventType::NodeSelected,
        JournalEventType::NodeResolved,
        JournalEventType::NodeExpired,
        JournalEventType::OutcomeAmbiguous,
        JournalEventType::ObligationOpened,
        JournalEventType::ObligationEscalated,
        JournalEventType::ObligationDisposed,
        JournalEventType::AssertionEstablished,
        JournalEventType::AssertionReinterpreted,
        JournalEventType::DisclosureAcknowledged,
        JournalEventType::RequestLateResult,
        JournalEventType::RoleHoldRequested,
        JournalEventType::RoleHoldReleased,
        JournalEventType::HoldResult,
        JournalEventType::CycleDetected,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            JournalEventType::GraphInstantiated => "graph.instantiated",
            JournalEventType::GraphResolved => "graph.resolved",
            JournalEventType::NodeSelected => "node.selected",
            JournalEventType::NodeResolved => "node.resolved",
            JournalEventType::NodeExpired => "node.expired",
            JournalEventType::OutcomeAmbiguous => "outcome.ambiguous",
            JournalEventType::ObligationOpened => "obligation.opened",
            JournalEventType::ObligationEscalated => "obligation.escalated",
            JournalEventType::ObligationDisposed => "obligation.disposed",
            JournalEventType::AssertionEstablished => "assertion.established",
            JournalEventType::AssertionReinterpreted => "assertion.reinterpreted",
            JournalEventType::DisclosureAcknowledged => "disclosure.acknowledged",
            JournalEventType::RequestLateResult => "request.late_result",
            JournalEventType::RoleHoldRequested => "role.hold_requested",
            JournalEventType::RoleHoldReleased => "role.hold_released",
            JournalEventType::HoldResult => "hold.result",
            JournalEventType::CycleDetected => "diagnostic.cycle_detected",
        }
    }

    pub fn parse(s: &str) -> Option<JournalEventType> {
        JournalEventType::ALL.into_iter().find(|t| t.as_str() == s)
    }

    fn label(self) -> &'static str {
        match self {
            JournalEventType::GraphInstantiated => "A graph instance was created",
            JournalEventType::GraphResolved => "A graph instance reached its resolution",
            JournalEventType::NodeSelected => "A development was selected",
            JournalEventType::NodeResolved => "A development ended with a named outcome",
            JournalEventType::NodeExpired => "A development passed its deadline",
            JournalEventType::OutcomeAmbiguous => "Several outcomes matched and none was committed",
            JournalEventType::ObligationOpened => "An obligation was opened",
            JournalEventType::ObligationEscalated => "An open obligation passed an escalation step",
            JournalEventType::ObligationDisposed => "An obligation was disposed of by authority",
            JournalEventType::AssertionEstablished => "A narrative assertion was established",
            JournalEventType::AssertionReinterpreted => "A narrative assertion replaced an earlier one",
            JournalEventType::DisclosureAcknowledged => "The audience was shown a disclosure",
            JournalEventType::RequestLateResult => "A result arrived for a request that had already ended",
            JournalEventType::RoleHoldRequested => "The world was asked to hold whoever fills a role",
            JournalEventType::RoleHoldReleased => "The world was asked to release a role's hold",
            JournalEventType::HoldResult => "The world answered a request about a role's hold",
            JournalEventType::CycleDetected => "A reaction chain repeated a state within one tick and was stopped",
        }
    }

    /// What the event's payload carries. The instance, node and occurrence it concerns are in the event record
    /// itself, not in the payload.
    fn fields(self) -> Vec<Value> {
        let text = |name: &'static str| carried(name, "string");
        match self {
            JournalEventType::GraphInstantiated | JournalEventType::GraphResolved => vec![text("graph_id")],
            JournalEventType::NodeSelected => vec![carried("score", "int")],
            JournalEventType::NodeResolved => vec![text("outcome")],
            JournalEventType::NodeExpired => vec![text("occurrence_id")],
            JournalEventType::OutcomeAmbiguous => vec![text("code")],
            JournalEventType::ObligationOpened => vec![text("obligation_id")],
            JournalEventType::ObligationEscalated => vec![text("obligation_id"), text("step")],
            JournalEventType::ObligationDisposed => vec![text("obligation_id"), text("disposition")],
            JournalEventType::AssertionEstablished => vec![text("assertion_id"), text("proposition")],
            JournalEventType::AssertionReinterpreted => vec![text("assertion_id")],
            JournalEventType::DisclosureAcknowledged => vec![text("disclosure_id"), text("audience_id")],
            JournalEventType::RequestLateResult => vec![text("request_id")],
            JournalEventType::RoleHoldRequested | JournalEventType::RoleHoldReleased => vec![text("role"), carried("entity", "entity"), text("hold")],
            JournalEventType::HoldResult => vec![text("request_id"), text("status")],
            JournalEventType::CycleDetected => vec![text("reason")],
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
        ("parameters", Value::List(vec![field("audience_id", "string", true), field("content_ref", "string", true), field("data", "any", true)])),
    ]);
    symbols.push((SymbolKind::Action, DISCLOSE, disclose, "Show the audience what a development discloses"));
    for t in JournalEventType::ALL {
        symbols.push((SymbolKind::Event, t.as_str(), Value::map([("fields", Value::List(t.fields()))]), t.label()));
    }
    symbols.push((SymbolKind::ObserverPolicy, PUBLIC_POLICY, Value::map([]), "Every observer may read it"));

    let mut v = Vocabulary::new();
    for (kind, id, definition, label) in symbols {
        let symbol = Symbol::new(kind, id, OWNER, VERSION, definition).expect("a built-in name is a well-formed symbol").with_label(label);
        v.define(symbol).expect("the built-in names do not collide");
    }
    v
}
