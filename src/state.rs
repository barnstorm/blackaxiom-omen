//! Mutable runtime records for OMEN graph instances, occurrences, bindings, requests,
//! obligations, assertions, disclosures, and narrative journal events (spec 7.2, 11-12, 16-18, 23).

use nexus::{ErrorCode, NexusError, Result, Tick, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstanceStatus {
    Created,
    Running,
    Suspended,
    Resolved,
    Failed,
    Cancelled,
}

impl InstanceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            InstanceStatus::Created => "created",
            InstanceStatus::Running => "running",
            InstanceStatus::Suspended => "suspended",
            InstanceStatus::Resolved => "resolved",
            InstanceStatus::Failed => "failed",
            InstanceStatus::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, InstanceStatus::Resolved | InstanceStatus::Failed | InstanceStatus::Cancelled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OccurrenceStatus {
    Selected,
    Active,
    Suspended,
    Resolved,
    Failed,
    Invalidated,
    Expired,
    Cancelled,
}

impl OccurrenceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            OccurrenceStatus::Selected => "selected",
            OccurrenceStatus::Active => "active",
            OccurrenceStatus::Suspended => "suspended",
            OccurrenceStatus::Resolved => "resolved",
            OccurrenceStatus::Failed => "failed",
            OccurrenceStatus::Invalidated => "invalidated",
            OccurrenceStatus::Expired => "expired",
            OccurrenceStatus::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            OccurrenceStatus::Resolved
                | OccurrenceStatus::Failed
                | OccurrenceStatus::Invalidated
                | OccurrenceStatus::Expired
                | OccurrenceStatus::Cancelled
        )
    }

    /// Validates permitted lifecycle state transitions (spec 12, AT-18).
    pub fn can_transition_to(self, next: OccurrenceStatus) -> bool {
        use OccurrenceStatus::*;
        match self {
            Selected => matches!(next, Active | Invalidated | Cancelled | Expired),
            Active => matches!(next, Resolved | Failed | Suspended | Invalidated | Expired | Cancelled),
            Suspended => matches!(next, Active | Invalidated | Expired | Cancelled | Failed),
            Resolved | Failed | Invalidated | Expired | Cancelled => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestStatus {
    Pending,
    Dispatched,
    Acknowledged,
    Completed,
    Failed,
    CancelRequested,
    Cancelled,
    Expired,
}

impl RequestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RequestStatus::Pending => "pending",
            RequestStatus::Dispatched => "dispatched",
            RequestStatus::Acknowledged => "acknowledged",
            RequestStatus::Completed => "completed",
            RequestStatus::Failed => "failed",
            RequestStatus::CancelRequested => "cancel_requested",
            RequestStatus::Cancelled => "cancelled",
            RequestStatus::Expired => "expired",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, RequestStatus::Completed | RequestStatus::Failed | RequestStatus::Cancelled | RequestStatus::Expired)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObligationStatus {
    Open,
    Suspended,
    Fulfilled,
    Broken,
    Waived,
    Invalidated,
}

impl ObligationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ObligationStatus::Open => "open",
            ObligationStatus::Suspended => "suspended",
            ObligationStatus::Fulfilled => "fulfilled",
            ObligationStatus::Broken => "broken",
            ObligationStatus::Waived => "waived",
            ObligationStatus::Invalidated => "invalidated",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ObligationStatus::Fulfilled | ObligationStatus::Broken | ObligationStatus::Waived | ObligationStatus::Invalidated
        )
    }
}

/// Role binding with full replacement history (spec 11, AT-11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingRecord {
    pub role_id: String,
    pub entities: Vec<String>,
    pub replacement_history: Vec<(Vec<String>, Vec<String>, String, Tick)>,
}

/// Durable occurrence created only upon scheduler selection (spec 12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Occurrence {
    pub occurrence_id: String,
    pub instance_id: String,
    pub node_id: String,
    pub status: OccurrenceStatus,
    pub bindings: BTreeMap<String, Vec<String>>,
    pub selected_tick: Tick,
    pub deadline_tick: Option<Tick>,
    pub outcome_id: Option<String>,
    pub exclusion_keys: Vec<String>,
    pub request_ids: Vec<String>,
    pub suspension_tokens: BTreeSet<String>,
    pub visibility_policy: String,
    /// What repeat limit this occurrence counts against (spec 12.1): the node, or the node and whoever was bound
    /// to the key roles when it was selected.
    pub repeat_key: String,
}

impl Occurrence {
    pub fn transition(&mut self, next: OccurrenceStatus) -> Result<()> {
        if !self.status.can_transition_to(next) {
            return Err(NexusError::new(
                ErrorCode::InvalidTransition,
                format!("illegal occurrence transition {} -> {}", self.status.as_str(), next.as_str()),
            ));
        }
        self.status = next;
        Ok(())
    }
}

/// Durable outbox request to a world provider or presentation host (spec 16.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalRequest {
    pub request_id: String,
    pub instance_id: String,
    pub occurrence_id: String,
    pub target_adapter: String, // "world" | "host" | "disclosure"
    pub action_type: String,
    pub parameters: Value,
    pub payload_hash: String,
    pub created_tick: Tick,
    pub deadline_tick: Option<Tick>,
    pub correlation_id: String,
    pub status: RequestStatus,
    pub result_payload: Value,
}

/// Narrative obligation tracking required disposition and once-per-threshold escalations (spec 17, AT-27..29).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObligationRecord {
    pub obligation_id: String,
    pub definition_id: String,
    pub instance_id: String,
    pub opening_occurrence_id: String,
    pub status: ObligationStatus,
    pub disposition: Option<String>,
    pub created_tick: Tick,
    pub deadline_tick: Tick,
    pub closure_required: bool,
    pub applied_escalations: BTreeSet<String>,
}

/// Narrative assertion with optional superseding link for reinterpretation without rewriting history (spec 18, AT-32).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssertionRecord {
    pub assertion_id: String,
    pub proposition: String,
    pub perspective: String,
    pub active: bool,
    pub created_tick: Tick,
    pub supersedes: Option<String>,
}

/// Audience disclosure recorded ONLY after explicit host acknowledgment (spec 18, AT-30).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisclosureRecord {
    pub disclosure_id: String,
    pub audience_id: String,
    pub content_ref: String,
    pub request_id: String,
    pub acknowledged: bool,
    pub ack_tick: Tick,
}

/// Monotonically sequenced narrative journal event with causal references (spec 23).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NarrativeEvent {
    pub event_id: String,
    pub sequence: u64,
    pub tick: Tick,
    pub event_type: String,
    pub instance_id: String,
    pub node_id: Option<String>,
    pub occurrence_id: Option<String>,
    pub payload: Value,
    pub cause_event_refs: Vec<String>,
    pub visibility: String,
}

/// Runtime state of one graph instance (spec 7.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphInstance {
    pub instance_id: String,
    pub graph_id: String,
    pub status: InstanceStatus,
    pub context: BTreeMap<String, Value>,
    pub bindings: BTreeMap<String, BindingRecord>,
    pub occurrences: BTreeMap<String, Occurrence>,
    pub obligations: BTreeMap<String, ObligationRecord>,
    pub assertions: BTreeMap<String, AssertionRecord>,
    pub disclosures: Vec<DisclosureRecord>,
    pub active_gates: BTreeSet<String>,
    pub urgency_adjustments: BTreeMap<String, i64>,
    pub node_selected_counts: BTreeMap<String, u32>,
    pub node_terminal_counts: BTreeMap<String, u32>,
    pub node_last_tick: BTreeMap<String, Tick>,
    /// The same three by repeat key (spec 12.1): the node id when the repeat scope is the instance, else the node id
    /// and the key roles' entities. The node's own counters above stay the node's totals.
    pub repeat_selected_counts: BTreeMap<String, u32>,
    pub repeat_terminal_counts: BTreeMap<String, u32>,
    pub repeat_last_tick: BTreeMap<String, Tick>,
    pub seen_event_types: BTreeSet<String>,
    /// The latest tick each world event type was seen at, for time-windowed conditions (`EventWithin`).
    pub event_last_tick: BTreeMap<String, Tick>,
    pub processed_edge_keys: BTreeSet<String>,
    pub terminal_outcome: Option<String>,
}

impl GraphInstance {
    pub fn new(instance_id: &str, graph_id: &str, context: BTreeMap<String, Value>) -> Self {
        GraphInstance {
            instance_id: instance_id.into(),
            graph_id: graph_id.into(),
            status: InstanceStatus::Running,
            context,
            bindings: BTreeMap::new(),
            occurrences: BTreeMap::new(),
            obligations: BTreeMap::new(),
            assertions: BTreeMap::new(),
            disclosures: Vec::new(),
            active_gates: BTreeSet::new(),
            urgency_adjustments: BTreeMap::new(),
            node_selected_counts: BTreeMap::new(),
            node_terminal_counts: BTreeMap::new(),
            node_last_tick: BTreeMap::new(),
            repeat_selected_counts: BTreeMap::new(),
            repeat_terminal_counts: BTreeMap::new(),
            repeat_last_tick: BTreeMap::new(),
            seen_event_types: BTreeSet::new(),
            event_last_tick: BTreeMap::new(),
            processed_edge_keys: BTreeSet::new(),
            terminal_outcome: None,
        }
    }
}
