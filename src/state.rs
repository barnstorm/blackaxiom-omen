//! Mutable runtime records for OMEN graph instances, occurrences, bindings, requests,
//! obligations, assertions, disclosures, and narrative journal events (spec 7.2, 11-12, 16-18, 23).
//! Each record writes itself as a `Value` and reads itself back (spec 6, 27.1), so a checkpoint keeps every
//! field and a restored record is the record that was saved.

use crate::schema::AssertionKind;
use nexus::message::{req, req_int, req_str};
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

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "created" => InstanceStatus::Created,
            "running" => InstanceStatus::Running,
            "suspended" => InstanceStatus::Suspended,
            "resolved" => InstanceStatus::Resolved,
            "failed" => InstanceStatus::Failed,
            "cancelled" => InstanceStatus::Cancelled,
            _ => return None,
        })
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

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "selected" => OccurrenceStatus::Selected,
            "active" => OccurrenceStatus::Active,
            "suspended" => OccurrenceStatus::Suspended,
            "resolved" => OccurrenceStatus::Resolved,
            "failed" => OccurrenceStatus::Failed,
            "invalidated" => OccurrenceStatus::Invalidated,
            "expired" => OccurrenceStatus::Expired,
            "cancelled" => OccurrenceStatus::Cancelled,
            _ => return None,
        })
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

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => RequestStatus::Pending,
            "dispatched" => RequestStatus::Dispatched,
            "acknowledged" => RequestStatus::Acknowledged,
            "completed" => RequestStatus::Completed,
            "failed" => RequestStatus::Failed,
            "cancel_requested" => RequestStatus::CancelRequested,
            "cancelled" => RequestStatus::Cancelled,
            "expired" => RequestStatus::Expired,
            _ => return None,
        })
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

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "open" => ObligationStatus::Open,
            "suspended" => ObligationStatus::Suspended,
            "fulfilled" => ObligationStatus::Fulfilled,
            "broken" => ObligationStatus::Broken,
            "waived" => ObligationStatus::Waived,
            "invalidated" => ObligationStatus::Invalidated,
            _ => return None,
        })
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

/// Current schema version of an [`ExternalRequest`] record (spec 6, 16).
pub const REQUEST_SCHEMA_VERSION: u32 = 1;

/// External entity reference bound to a role on a request (spec 6: "Every external reference shall include provider
/// ID, world ID, entity type, and entity ID"; spec 16: "binding references").
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BindingReference {
    pub role_id: String,
    pub provider_id: String,
    pub world_id: String,
    pub entity_type: String,
    pub entity_id: String,
}

/// Durable outbox request to a world provider or presentation host (spec 16, 16.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalRequest {
    pub request_id: String,
    pub instance_id: String,
    pub occurrence_id: String,
    pub target_adapter: String, // "world" | "host" | "disclosure"
    pub action_type: String,
    pub parameters: Value,
    pub payload_hash: String,
    /// Bound external entity references carried by this request (spec 16, 6).
    pub binding_references: Vec<BindingReference>,
    /// Record schema version (spec 6, 16).
    pub schema_version: u32,
    /// World provider frontier revision the request was created against, where applicable (`Some` for `"world"`
    /// requests after a frontier has been read; `None` for `"host"` and `"disclosure"` requests; spec 16).
    pub expected_provider_revision: Option<String>,
    pub created_tick: Tick,
    pub deadline_tick: Option<Tick>,
    pub correlation_id: String,
    pub status: RequestStatus,
    pub result_payload: Value,
    /// Which attempt of its occurrence's request this is, from 1 (spec 16: "attempt number"); a retry is a new
    /// request with the next number.
    pub attempt: u32,
}

/// Narrative obligation tracking required disposition and once-per-threshold escalations (spec 17, AT-27..29).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObligationRecord {
    pub obligation_id: String,
    pub definition_id: String,
    pub instance_id: String,
    pub opening_occurrence_id: String,
    /// Narrative journal event ID that opened this obligation (spec 17: "opening occurrence and event references").
    pub opening_event_id: Option<String>,
    /// Role bindings held by the opening occurrence when this obligation opened (spec 17: "relevant bindings").
    pub relevant_bindings: BTreeMap<String, Vec<String>>,
    pub status: ObligationStatus,
    pub disposition: Option<String>,
    pub created_tick: Tick,
    pub deadline_tick: Tick,
    /// The tick at which the open obligation was found past its deadline, once it has been (spec 17). The
    /// obligation is not closed by this: it has the status it has.
    pub deadline_expired_tick: Option<Tick>,
    pub closure_required: bool,
    pub applied_escalations: BTreeSet<String>,
    /// The obligation's priority, from its definition when it opened (spec 17: "Each obligation shall contain ...
    /// priority"): what it adds to the score of a development that can dispose of it (spec 15.1
    /// `obligation_adjustment`). Written only when it is not zero.
    pub priority: i64,
}

/// Narrative assertion with optional superseding link for reinterpretation without rewriting history (spec 18, AT-32).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssertionRecord {
    pub assertion_id: String,
    pub proposition: String,
    pub perspective: String,
    /// Belief vs verified world fact distinction (spec 18).
    pub kind: AssertionKind,
    /// Causal/evidence references supporting this assertion (spec 18: "supporting references").
    pub supporting_refs: Vec<String>,
    /// Narrative journal event ID that created this assertion (spec 18: "creation event").
    pub creation_event_id: Option<String>,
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
    /// Facts permitted to be disclosed by this disclosure request (spec 18).
    pub permitted_facts: Vec<String>,
    /// Optional presentation perspective specified on the disclosure request (spec 18).
    pub perspective: Option<String>,
    /// Validated acknowledgment payload supplied by the host on `core:acknowledge_disclosure` (spec 18).
    pub ack_payload: Value,
}

/// Recorded committed world event matched/delivered to an instance, persisted across checkpoints (spec 9.3, OM-03.T1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchedEvent {
    pub event_id: String,
    pub event_type: String,
    pub tick: Tick,
    pub actor_id: Option<String>,
    pub subject_ids: Vec<String>,
    pub payload: Value,
    /// The event's sequence in the world's journal: the order in which consuming conditions take events (the
    /// earliest first), and where a paged-out event is read back from (spec 28: "paged journal storage"). 0 in a
    /// record restored from a checkpoint written before it was kept.
    pub sequence: u64,
}

/// Events of one kind that an instance's consuming conditions could take, beyond the record the instance keeps of
/// that kind, and that it leaves in the world's journal (spec 28: "Bound memory use with paged journal storage and
/// indexes"; 9.3: "For a historical event trigger, store the event ID and consumption scope"). Events of one kind
/// (`routing::signature`: the same type, actor and subjects, and the payload fields the conditions read) satisfy the
/// same conditions, so the instance keeps the earliest in full and counts the rest; each is still taken once, in the
/// world's order, and read back from the world's journal when the one before it is taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PagedRun {
    /// The earliest of them, in full: the next a consuming condition of this kind takes.
    pub next: MatchedEvent,
    /// How many there are, `next` included.
    pub count: u64,
    /// The world sequence of the latest of them: the run ends there.
    pub last_sequence: u64,
}

impl PagedRun {
    pub fn to_value(&self) -> Value {
        Value::map([("next", self.next.to_value()), ("count", (self.count as i64).into()), ("last_sequence", (self.last_sequence as i64).into())])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let count = req_int(v, "count")?;
        let last_sequence = req_int(v, "last_sequence")?;
        if count < 1 || last_sequence < 0 {
            return Err(bad("a paged run counts at least one event at a sequence that is not negative"));
        }
        Ok(PagedRun { next: MatchedEvent::from_value(req(v, "next")?)?, count: count as u64, last_sequence: last_sequence as u64 })
    }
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
    pub context: BTreeMap<nexus::Text, Value>,
    /// Instance-scoped role bindings (spec 11: `BindingScope::Instance`).
    pub bindings: BTreeMap<String, BindingRecord>,
    /// Arc-scoped role bindings: `arc_id -> (role_id -> BindingRecord)` (spec 11: `BindingScope::Arc`).
    pub arc_bindings: BTreeMap<String, BTreeMap<String, BindingRecord>>,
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
    /// Contextual matched world event records delivered to this instance (spec 9.3, OM-03.T1).
    pub matched_events: Vec<MatchedEvent>,
    /// Event kind (`routing::signature`) -> the events of it a consuming condition could take beyond the record kept
    /// of the kind, left in the world's journal ([`PagedRun`]).
    pub paged_events: BTreeMap<String, PagedRun>,
    /// The idempotency keys of the effect edges processed for this instance, `edge id|source occurrence id` (spec
    /// 10: "Process effect edges once for each matching committed source occurrence and edge ID. Record their
    /// idempotency keys").
    pub processed_edge_keys: BTreeSet<String>,
    /// Node id -> the suspension tokens a `suspends` edge put on the node and no `resumes` edge has taken off. A node
    /// with a token starts no occurrence (spec 10: "Multiple suspension tokens shall remain independent").
    pub node_suspensions: BTreeMap<String, BTreeSet<String>>,
    /// Consumption scope -> the ids of the world events a selection consumed under it (spec 9.3: "For a historical
    /// event trigger, store the event ID and consumption scope"; AT-07).
    pub consumed_events: BTreeMap<String, BTreeSet<String>>,
    pub terminal_outcome: Option<String>,
    /// The outcome groups no permitted resolution is left for, recorded once each as `MILESTONE_BLOCKED` (spec 13).
    pub blocked_milestones: BTreeSet<String>,
    /// Logical tick at which this graph instance was created (for milestone evaluation boundaries, spec 13).
    pub created_tick: Tick,
    /// Node id -> the tick from which the node has been a candidate without being selected (spec 15.1
    /// `age_adjustment`): set when the scheduler first finds it a candidate, kept while it is deferred, removed when
    /// it is selected or is no longer a candidate. Logical ticks only, so repeated epochs at one tick do not age it
    /// (spec 15.2).
    pub eligible_since: BTreeMap<String, Tick>,
}

impl GraphInstance {
    /// What the story of this instance is, without how often or when it got there (spec 19.2, AT-34): its status,
    /// bindings, gates, active assertions, obligations by definition and status, suspension tokens, consumed events,
    /// disclosures, the repeat keys it has selected and the nodes it has in flight. Two moments with the same
    /// semantic state are equivalent; counters, ids and ticks are not part of it.
    pub fn semantic_state(&self) -> Value {
        let mut obligations: Vec<Value> = self.obligations.values().map(|o| Value::List(vec![o.definition_id.as_str().into(), o.status.as_str().into()])).collect();
        obligations.sort_by_key(nexus::json::encode);
        let assertions: BTreeSet<(String, String)> = self.assertions.values().filter(|a| a.active).map(|a| (a.proposition.clone(), a.perspective.clone())).collect();
        let in_flight: BTreeSet<&str> = self.occurrences.values().filter(|o| !o.status.is_terminal()).map(|o| o.node_id.as_str()).collect();
        let disclosures: BTreeSet<(&str, &str)> = self.disclosures.iter().map(|d| (d.audience_id.as_str(), d.content_ref.as_str())).collect();
        Value::map([
            ("status", self.status.as_str().into()),
            ("bindings", Value::Map(self.bindings.iter().map(|(r, b)| (r.into(), strs(b.entities.iter().cloned()))).collect())),
            ("blocked_milestones", strs(self.blocked_milestones.iter().cloned())),
            ("gates", strs(self.active_gates.iter().cloned())),
            ("assertions", Value::List(assertions.into_iter().map(|(p, v)| Value::List(vec![p.into(), v.into()])).collect())),
            ("obligations", Value::List(obligations)),
            ("suspensions", Value::Map(self.node_suspensions.iter().map(|(n, t)| (n.into(), strs(t.iter().cloned()))).collect())),
            ("consumed", Value::Map(self.consumed_events.iter().map(|(c, ids)| (c.into(), strs(ids.iter().cloned()))).collect())),
            ("disclosures", Value::List(disclosures.into_iter().map(|(a, c)| Value::List(vec![a.into(), c.into()])).collect())),
            ("repeat_keys", strs(self.repeat_selected_counts.keys().cloned())),
            ("in_flight", strs(in_flight.into_iter().map(str::to_string))),
        ])
    }

    pub fn new(instance_id: &str, graph_id: &str, context: BTreeMap<nexus::Text, Value>) -> Self {
        GraphInstance {
            instance_id: instance_id.into(),
            graph_id: graph_id.into(),
            status: InstanceStatus::Running,
            context,
            bindings: BTreeMap::new(),
            arc_bindings: BTreeMap::new(),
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
            matched_events: Vec::new(),
            paged_events: BTreeMap::new(),
            processed_edge_keys: BTreeSet::new(),
            node_suspensions: BTreeMap::new(),
            consumed_events: BTreeMap::new(),
            terminal_outcome: None,
            blocked_milestones: BTreeSet::new(),
            created_tick: 0,
            eligible_since: BTreeMap::new(),
        }
    }
}

// --------------------------------------------------------------------------------- Canonical record forms (spec 6, 27.1)

fn bad(what: &str) -> NexusError {
    NexusError::new(ErrorCode::InvalidSchema, format!("omen record: {what}"))
}

fn strs<I: IntoIterator<Item = String>>(items: I) -> Value {
    Value::List(items.into_iter().map(Value::from).collect())
}

fn str_list(v: &Value) -> Result<Vec<String>> {
    match v {
        Value::List(l) => l.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| bad("expected a list of strings"))).collect(),
        _ => Err(bad("expected a list of strings")),
    }
}

fn str_set(v: &Value) -> Result<BTreeSet<String>> {
    str_list(v).map(|l| l.into_iter().collect())
}

fn str_lists(v: &Value) -> Result<BTreeMap<String, Vec<String>>> {
    match v {
        Value::Map(m) => m.iter().map(|(k, x)| Ok((k.into(), str_list(x)?))).collect(),
        _ => Err(bad("expected a map of lists of strings")),
    }
}

/// A map of integers, each widened to `i64` on the way out and checked for range on the way back.
fn ints<T: Into<i64> + Copy>(m: &BTreeMap<String, T>) -> Value {
    Value::Map(m.iter().map(|(k, v)| (k.into(), (*v).into().into())).collect())
}

fn ints_back<T: TryFrom<i64>>(v: &Value) -> Result<BTreeMap<String, T>> {
    match v {
        Value::Map(m) => m.iter().map(|(k, x)| {
            let i = x.as_int().ok_or_else(|| bad("expected a map of integers"))?;
            let t = T::try_from(i).map_err(|_| bad("integer out of range"))?;
            Ok((k.into(), t))
        }).collect(),
        _ => Err(bad("expected a map of integers")),
    }
}

fn req_u64(v: &Value, key: &str) -> Result<u64> {
    u64::try_from(req_int(v, key)?).map_err(|_| bad(&format!("field {key:?} out of range")))
}

fn req_bool(v: &Value, key: &str) -> Result<bool> {
    req(v, key)?.as_bool().ok_or_else(|| bad(&format!("field {key:?} must be a boolean")))
}

/// An optional field is written as `null` and read back as `None`; it is never absent.
fn opt_str(v: &Value, key: &str) -> Result<Option<String>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Str(s)) => Ok(Some(s.to_string())),
        Some(_) => Err(bad(&format!("field {key:?} must be a string or null"))),
    }
}

fn opt_int(v: &Value, key: &str) -> Result<Option<i64>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Int(i)) => Ok(Some(*i)),
        Some(_) => Err(bad(&format!("field {key:?} must be an integer or null"))),
    }
}

/// A list of records, each under `key` of `v`.
fn records<T>(v: &Value, key: &str, read: impl Fn(&Value) -> Result<T>) -> Result<Vec<T>> {
    req(v, key)?.as_list().ok_or_else(|| bad(&format!("field {key:?} must be a list")))?.iter().map(read).collect()
}

/// A map of records keyed by id, each read with `read`.
pub(crate) fn record_map<T, M: FromIterator<(String, T)>>(v: &Value, key: &str, read: impl Fn(&Value) -> Result<T>) -> Result<M> {
    match v.get(key) {
        None => Err(bad(&format!("missing field {key:?}"))),
        Some(Value::Map(m)) => m.iter().map(|(k, x)| Ok((k.into(), read(x)?))).collect(),
        Some(_) => Err(bad(&format!("field {key:?} must be a map"))),
    }
}

fn status<T>(v: &Value, key: &str, parse: impl Fn(&str) -> Option<T>, what: &str) -> Result<T> {
    let s = req_str(v, key)?;
    parse(&s).ok_or_else(|| bad(&format!("unknown {what} {s:?}")))
}

impl BindingRecord {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("role_id", self.role_id.as_str().into()),
            ("entities", strs(self.entities.iter().cloned())),
            (
                "replacement_history",
                Value::List(self.replacement_history.iter().map(|(old, new, cause, tick)| {
                    Value::map([("old", strs(old.iter().cloned())), ("new", strs(new.iter().cloned())), ("cause", cause.as_str().into()), ("tick", (*tick).into())])
                }).collect()),
            ),
        ])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let history = records(v, "replacement_history", |h| {
            Ok((str_list(req(h, "old")?)?, str_list(req(h, "new")?)?, req_str(h, "cause")?, req_int(h, "tick")?))
        })?;
        Ok(BindingRecord { role_id: req_str(v, "role_id")?, entities: str_list(req(v, "entities")?)?, replacement_history: history })
    }
}

impl Occurrence {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("id", self.occurrence_id.as_str().into()),
            ("instance_id", self.instance_id.as_str().into()),
            ("node_id", self.node_id.as_str().into()),
            ("status", self.status.as_str().into()),
            ("outcome", self.outcome_id.as_deref().map_or(Value::Null, Value::from)),
            ("bindings", Value::Map(self.bindings.iter().map(|(r, e)| (r.into(), strs(e.iter().cloned()))).collect())),
            ("selected_tick", self.selected_tick.into()),
            ("deadline_tick", self.deadline_tick.map_or(Value::Null, |t| t.into())),
            ("exclusion_keys", strs(self.exclusion_keys.iter().cloned())),
            ("request_ids", strs(self.request_ids.iter().cloned())),
            ("suspension_tokens", strs(self.suspension_tokens.iter().cloned())),
            ("visibility_policy", self.visibility_policy.as_str().into()),
            ("repeat_key", self.repeat_key.as_str().into()),
        ])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        Ok(Occurrence {
            occurrence_id: req_str(v, "id")?,
            instance_id: req_str(v, "instance_id")?,
            node_id: req_str(v, "node_id")?,
            status: status(v, "status", OccurrenceStatus::parse, "occurrence status")?,
            outcome_id: opt_str(v, "outcome")?,
            bindings: str_lists(req(v, "bindings")?)?,
            selected_tick: req_int(v, "selected_tick")?,
            deadline_tick: opt_int(v, "deadline_tick")?,
            exclusion_keys: str_list(req(v, "exclusion_keys")?)?,
            request_ids: str_list(req(v, "request_ids")?)?,
            suspension_tokens: str_set(req(v, "suspension_tokens")?)?,
            visibility_policy: req_str(v, "visibility_policy")?,
            repeat_key: req_str(v, "repeat_key")?,
        })
    }
}

impl BindingReference {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("role_id", self.role_id.as_str().into()),
            ("provider_id", self.provider_id.as_str().into()),
            ("world_id", self.world_id.as_str().into()),
            ("entity_type", self.entity_type.as_str().into()),
            ("entity_id", self.entity_id.as_str().into()),
        ])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        Ok(BindingReference {
            role_id: req_str(v, "role_id")?,
            provider_id: req_str(v, "provider_id")?,
            world_id: req_str(v, "world_id")?,
            entity_type: req_str(v, "entity_type")?,
            entity_id: req_str(v, "entity_id")?,
        })
    }
}

impl ExternalRequest {
    pub const SCHEMA_VERSION: u32 = REQUEST_SCHEMA_VERSION;

    /// Whether this engine reads the request record's schema ([`REQUEST_SCHEMA_VERSION`]). A pending request at
    /// another version needs a declared request migration (spec 27.4: "Migrate pending request schemas only when the
    /// receiving adapter supports the migration"); none is declared, so a checkpoint holding one is refused.
    pub fn schema_is_current(&self) -> bool {
        self.schema_version == REQUEST_SCHEMA_VERSION
    }

    pub fn to_value(&self) -> Value {
        let mut v = Value::map([
            ("request_id", self.request_id.as_str().into()),
            ("instance_id", self.instance_id.as_str().into()),
            ("occurrence_id", self.occurrence_id.as_str().into()),
            ("target_adapter", self.target_adapter.as_str().into()),
            ("action_type", self.action_type.as_str().into()),
            ("parameters", self.parameters.clone()),
            ("payload_hash", self.payload_hash.as_str().into()),
            ("created_tick", self.created_tick.into()),
            ("deadline_tick", self.deadline_tick.map_or(Value::Null, |t| t.into())),
            ("correlation_id", self.correlation_id.as_str().into()),
            ("status", self.status.as_str().into()),
            ("result_payload", self.result_payload.clone()),
            ("attempt", (self.attempt as i64).into()),
        ]);
        // Optional fields are written only when non-default so checkpoints written before them re-hash identically.
        if !self.binding_references.is_empty() {
            if let Value::Map(m) = &mut v {
                m.insert("binding_references".into(), Value::List(self.binding_references.iter().map(BindingReference::to_value).collect()));
            }
        }
        if self.schema_version != Self::SCHEMA_VERSION {
            if let Value::Map(m) = &mut v {
                m.insert("schema_version".into(), (self.schema_version as i64).into());
            }
        }
        if let Some(rev) = &self.expected_provider_revision {
            if let Value::Map(m) = &mut v {
                m.insert("expected_provider_revision".into(), rev.as_str().into());
            }
        }
        v
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let binding_references = match v.get("binding_references") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::List(l)) => l.iter().map(BindingReference::from_value).collect::<Result<Vec<_>>>()?,
            Some(_) => return Err(bad("field \"binding_references\" must be a list")),
        };
        Ok(ExternalRequest {
            request_id: req_str(v, "request_id")?,
            instance_id: req_str(v, "instance_id")?,
            occurrence_id: req_str(v, "occurrence_id")?,
            target_adapter: req_str(v, "target_adapter")?,
            action_type: req_str(v, "action_type")?,
            parameters: req(v, "parameters")?.clone(),
            payload_hash: req_str(v, "payload_hash")?,
            binding_references,
            // Absent in a record written before the field was (read as version 1); a value that is not a version is
            // refused, never coerced (the migration of an older record is declared in `domain.rs`, not made here).
            schema_version: match opt_int(v, "schema_version")? {
                None => Self::SCHEMA_VERSION as i64,
                Some(n) if n >= 1 => n,
                Some(n) => return Err(bad(&format!("request {}: schema_version {n} is not a schema version", req_str(v, "request_id")?))),
            } as u32,
            expected_provider_revision: opt_str(v, "expected_provider_revision")?,
            created_tick: req_int(v, "created_tick")?,
            deadline_tick: opt_int(v, "deadline_tick")?,
            correlation_id: req_str(v, "correlation_id")?,
            status: status(v, "status", RequestStatus::parse, "request status")?,
            result_payload: req(v, "result_payload")?.clone(),
            attempt: match opt_int(v, "attempt")? {
                None => 1,
                Some(n) if n >= 1 => n,
                Some(n) => return Err(bad(&format!("request {}: attempt {n} is not an attempt number", req_str(v, "request_id")?))),
            } as u32,
        })
    }
}

impl ObligationRecord {
    pub fn to_value(&self) -> Value {
        let mut v = Value::map([
            ("id", self.obligation_id.as_str().into()),
            ("definition_id", self.definition_id.as_str().into()),
            ("instance_id", self.instance_id.as_str().into()),
            ("opening_occurrence_id", self.opening_occurrence_id.as_str().into()),
            ("status", self.status.as_str().into()),
            ("disposition", self.disposition.as_deref().map_or(Value::Null, Value::from)),
            ("created_tick", self.created_tick.into()),
            ("deadline_tick", self.deadline_tick.into()),
            ("deadline_expired_tick", self.deadline_expired_tick.map_or(Value::Null, |t| t.into())),
            ("closure_required", self.closure_required.into()),
            ("applied_escalations", strs(self.applied_escalations.iter().cloned())),
        ]);
        if let Value::Map(m) = &mut v {
            if self.priority != 0 {
                m.insert("priority".into(), self.priority.into());
            }
            if let Some(ev) = &self.opening_event_id {
                m.insert("opening_event_id".into(), ev.as_str().into());
            }
            if !self.relevant_bindings.is_empty() {
                m.insert(
                    "relevant_bindings".into(),
                    Value::Map(self.relevant_bindings.iter().map(|(r, ents)| (r.into(), strs(ents.iter().cloned()))).collect()),
                );
            }
        }
        v
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let relevant_bindings = match v.get("relevant_bindings") {
            None | Some(Value::Null) => BTreeMap::new(),
            Some(Value::Map(m)) => m.iter().map(|(r, xs)| Ok((r.to_string(), str_list(xs)?))).collect::<Result<_>>()?,
            Some(_) => return Err(bad("field \"relevant_bindings\" must be a map")),
        };
        Ok(ObligationRecord {
            obligation_id: req_str(v, "id")?,
            definition_id: req_str(v, "definition_id")?,
            instance_id: req_str(v, "instance_id")?,
            opening_occurrence_id: req_str(v, "opening_occurrence_id")?,
            opening_event_id: opt_str(v, "opening_event_id")?,
            relevant_bindings,
            status: status(v, "status", ObligationStatus::parse, "obligation status")?,
            disposition: opt_str(v, "disposition")?,
            created_tick: req_int(v, "created_tick")?,
            deadline_tick: req_int(v, "deadline_tick")?,
            deadline_expired_tick: opt_int(v, "deadline_expired_tick")?,
            closure_required: req_bool(v, "closure_required")?,
            applied_escalations: str_set(req(v, "applied_escalations")?)?,
            priority: opt_int(v, "priority")?.unwrap_or(0),
        })
    }
}

impl AssertionRecord {
    pub fn to_value(&self) -> Value {
        let mut v = Value::map([
            ("id", self.assertion_id.as_str().into()),
            ("proposition", self.proposition.as_str().into()),
            ("perspective", self.perspective.as_str().into()),
            ("active", self.active.into()),
            ("created_tick", self.created_tick.into()),
            ("supersedes", self.supersedes.as_deref().map_or(Value::Null, Value::from)),
        ]);
        if let Value::Map(m) = &mut v {
            if self.kind != AssertionKind::Belief {
                m.insert("kind".into(), self.kind.as_str().into());
            }
            if !self.supporting_refs.is_empty() {
                m.insert("supporting_refs".into(), strs(self.supporting_refs.iter().cloned()));
            }
            if let Some(ev) = &self.creation_event_id {
                m.insert("creation_event_id".into(), ev.as_str().into());
            }
        }
        v
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let kind = match opt_str(v, "kind")? {
            None => AssertionKind::Belief,
            Some(s) => AssertionKind::parse(&s).ok_or_else(|| bad(&format!("unknown assertion kind {s:?}")))?,
        };
        let supporting_refs = match v.get("supporting_refs") {
            None | Some(Value::Null) => Vec::new(),
            Some(l) => str_list(l)?,
        };
        Ok(AssertionRecord {
            assertion_id: req_str(v, "id")?,
            proposition: req_str(v, "proposition")?,
            perspective: req_str(v, "perspective")?,
            kind,
            supporting_refs,
            creation_event_id: opt_str(v, "creation_event_id")?,
            active: req_bool(v, "active")?,
            created_tick: req_int(v, "created_tick")?,
            supersedes: opt_str(v, "supersedes")?,
        })
    }
}

impl DisclosureRecord {
    pub fn to_value(&self) -> Value {
        let mut v = Value::map([
            ("id", self.disclosure_id.as_str().into()),
            ("audience_id", self.audience_id.as_str().into()),
            ("content_ref", self.content_ref.as_str().into()),
            ("request_id", self.request_id.as_str().into()),
            ("acknowledged", self.acknowledged.into()),
            ("ack_tick", self.ack_tick.into()),
        ]);
        if let Value::Map(m) = &mut v {
            if !self.permitted_facts.is_empty() {
                m.insert("permitted_facts".into(), strs(self.permitted_facts.iter().cloned()));
            }
            if let Some(p) = &self.perspective {
                m.insert("perspective".into(), p.as_str().into());
            }
            if self.ack_payload != Value::Null {
                m.insert("ack_payload".into(), self.ack_payload.clone());
            }
        }
        v
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let permitted_facts = match v.get("permitted_facts") {
            None | Some(Value::Null) => Vec::new(),
            Some(l) => str_list(l)?,
        };
        Ok(DisclosureRecord {
            disclosure_id: req_str(v, "id")?,
            audience_id: req_str(v, "audience_id")?,
            content_ref: req_str(v, "content_ref")?,
            request_id: req_str(v, "request_id")?,
            acknowledged: req_bool(v, "acknowledged")?,
            ack_tick: req_int(v, "ack_tick")?,
            permitted_facts,
            perspective: opt_str(v, "perspective")?,
            ack_payload: v.get("ack_payload").cloned().unwrap_or(Value::Null),
        })
    }
}

impl MatchedEvent {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("event_id", self.event_id.as_str().into()),
            ("event_type", self.event_type.as_str().into()),
            ("tick", self.tick.into()),
            ("actor_id", self.actor_id.as_deref().map_or(Value::Null, Value::from)),
            ("subject_ids", strs(self.subject_ids.iter().cloned())),
            ("payload", self.payload.clone()),
            ("sequence", (self.sequence as i64).into()),
        ])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        Ok(MatchedEvent {
            event_id: req_str(v, "event_id")?,
            event_type: req_str(v, "event_type")?,
            tick: req_int(v, "tick")?,
            actor_id: opt_str(v, "actor_id")?,
            subject_ids: str_list(req(v, "subject_ids")?)?,
            payload: req(v, "payload")?.clone(),
            sequence: match opt_int(v, "sequence")? {
                None => 0,
                Some(n) if n >= 0 => n as u64,
                Some(_) => return Err(bad("field \"sequence\" must not be negative")),
            },
        })
    }
}

impl NarrativeEvent {
    pub fn to_value(&self) -> Value {
        Value::map([
            ("event_id", self.event_id.as_str().into()),
            ("sequence", (self.sequence as i64).into()),
            ("tick", self.tick.into()),
            ("event_type", self.event_type.as_str().into()),
            ("instance_id", self.instance_id.as_str().into()),
            ("node_id", self.node_id.as_deref().map_or(Value::Null, Value::from)),
            ("occurrence_id", self.occurrence_id.as_deref().map_or(Value::Null, Value::from)),
            ("payload", self.payload.clone()),
            ("cause_event_refs", strs(self.cause_event_refs.iter().cloned())),
            ("visibility", self.visibility.as_str().into()),
        ])
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        Ok(NarrativeEvent {
            event_id: req_str(v, "event_id")?,
            sequence: req_u64(v, "sequence")?,
            tick: req_int(v, "tick")?,
            event_type: req_str(v, "event_type")?,
            instance_id: req_str(v, "instance_id")?,
            node_id: opt_str(v, "node_id")?,
            occurrence_id: opt_str(v, "occurrence_id")?,
            payload: req(v, "payload")?.clone(),
            cause_event_refs: str_list(req(v, "cause_event_refs")?)?,
            visibility: req_str(v, "visibility")?,
        })
    }
}

impl GraphInstance {
    /// The instance with every field: what a checkpoint keeps (spec 7.2, 27.1) and what the canonical state is
    /// made of.
    pub fn to_value(&self) -> Value {
        let mut val = Value::map([
            ("id", self.instance_id.as_str().into()),
            ("graph_id", self.graph_id.as_str().into()),
            ("status", self.status.as_str().into()),
            ("context", Value::Map(self.context.clone().into())),
            ("bindings", Value::Map(self.bindings.iter().map(|(r, b)| (r.into(), b.to_value())).collect())),
            ("occurrences", Value::List(self.occurrences.values().map(Occurrence::to_value).collect())),
            ("obligations", Value::List(self.obligations.values().map(ObligationRecord::to_value).collect())),
            ("assertions", Value::List(self.assertions.values().map(AssertionRecord::to_value).collect())),
            ("disclosures", Value::List(self.disclosures.iter().map(DisclosureRecord::to_value).collect())),
            ("active_gates", strs(self.active_gates.iter().cloned())),
            ("urgency_adjustments", ints(&self.urgency_adjustments)),
            ("node_selected_counts", ints(&self.node_selected_counts)),
            ("node_terminal_counts", ints(&self.node_terminal_counts)),
            ("node_last_tick", ints(&self.node_last_tick)),
            ("repeat_selected_counts", ints(&self.repeat_selected_counts)),
            ("repeat_terminal_counts", ints(&self.repeat_terminal_counts)),
            ("repeat_last_tick", ints(&self.repeat_last_tick)),
            ("seen_event_types", strs(self.seen_event_types.iter().cloned())),
            ("event_last_tick", ints(&self.event_last_tick)),
            ("processed_edge_keys", strs(self.processed_edge_keys.iter().cloned())),
            ("terminal_outcome", self.terminal_outcome.as_deref().map_or(Value::Null, Value::from)),
        ]);
        if !self.matched_events.is_empty() {
            if let Value::Map(m) = &mut val {
                m.insert("matched_events".into(), Value::List(self.matched_events.iter().map(MatchedEvent::to_value).collect()));
            }
        }
        // Written only when a node holds a token, so an instance with none has the form it always had.
        let suspended: BTreeMap<nexus::Text, Value> = self.node_suspensions.iter().filter(|(_, t)| !t.is_empty()).map(|(n, t)| (n.into(), strs(t.iter().cloned()))).collect();
        if !suspended.is_empty() {
            if let Value::Map(m) = &mut val {
                m.insert("node_suspensions".into(), Value::Map(suspended.into()));
            }
        }
        if !self.eligible_since.is_empty() {
            if let Value::Map(m) = &mut val {
                m.insert("eligible_since".into(), ints(&self.eligible_since));
            }
        }
        // Likewise only once an outcome group has been found blocked.
        if !self.blocked_milestones.is_empty() {
            if let Value::Map(m) = &mut val {
                m.insert("blocked_milestones".into(), strs(self.blocked_milestones.iter().cloned()));
            }
        }
        if self.created_tick != 0 {
            if let Value::Map(m) = &mut val {
                m.insert("created_tick".into(), self.created_tick.into());
            }
        }
        // Likewise only when an event has been consumed.
        if !self.consumed_events.is_empty() {
            if let Value::Map(m) = &mut val {
                m.insert("consumed_events".into(), Value::Map(self.consumed_events.iter().map(|(c, ids)| (c.into(), strs(ids.iter().cloned()))).collect()));
            }
        }
        if !self.arc_bindings.is_empty() {
            if let Value::Map(m) = &mut val {
                m.insert(
                    "arc_bindings".into(),
                    Value::Map(
                        self.arc_bindings
                            .iter()
                            .map(|(arc, roles)| (arc.into(), Value::Map(roles.iter().map(|(r, b)| (r.into(), b.to_value())).collect())))
                            .collect(),
                    ),
                );
            }
        }
        // Likewise only when events are left in the world's journal.
        if !self.paged_events.is_empty() {
            if let Value::Map(m) = &mut val {
                m.insert("paged_events".into(), Value::Map(self.paged_events.iter().map(|(k, r)| (k.into(), r.to_value())).collect()));
            }
        }
        val
    }

    pub fn from_value(v: &Value) -> Result<Self> {
        let context = match req(v, "context")? {
            Value::Map(m) => m.clone(),
            _ => return Err(bad("field \"context\" must be a map")),
        };
        let occurrences = records(v, "occurrences", Occurrence::from_value)?;
        let obligations = records(v, "obligations", ObligationRecord::from_value)?;
        let assertions = records(v, "assertions", AssertionRecord::from_value)?;
        Ok(GraphInstance {
            instance_id: req_str(v, "id")?,
            graph_id: req_str(v, "graph_id")?,
            status: status(v, "status", InstanceStatus::parse, "instance status")?,
            context: context.into_inner(),
            bindings: record_map(v, "bindings", BindingRecord::from_value)?,
            arc_bindings: match v.get("arc_bindings") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m
                    .iter()
                    .map(|(arc, rm)| Ok((arc.into(), record_map(&Value::map([("r", rm.clone())]), "r", BindingRecord::from_value)?)))
                    .collect::<Result<_>>()?,
                Some(_) => return Err(bad("field \"arc_bindings\" must be a map")),
            },
            occurrences: occurrences.into_iter().map(|o| (o.occurrence_id.clone(), o)).collect(),
            obligations: obligations.into_iter().map(|o| (o.obligation_id.clone(), o)).collect(),
            assertions: assertions.into_iter().map(|a| (a.assertion_id.clone(), a)).collect(),
            disclosures: records(v, "disclosures", DisclosureRecord::from_value)?,
            active_gates: str_set(req(v, "active_gates")?)?,
            urgency_adjustments: ints_back(req(v, "urgency_adjustments")?)?,
            node_selected_counts: ints_back(req(v, "node_selected_counts")?)?,
            node_terminal_counts: ints_back(req(v, "node_terminal_counts")?)?,
            node_last_tick: ints_back(req(v, "node_last_tick")?)?,
            repeat_selected_counts: ints_back(req(v, "repeat_selected_counts")?)?,
            repeat_terminal_counts: ints_back(req(v, "repeat_terminal_counts")?)?,
            repeat_last_tick: ints_back(req(v, "repeat_last_tick")?)?,
            seen_event_types: str_set(req(v, "seen_event_types")?)?,
            event_last_tick: ints_back(req(v, "event_last_tick")?)?,
            matched_events: match v.get("matched_events") {
                None => Vec::new(),
                Some(_) => records(v, "matched_events", MatchedEvent::from_value)?,
            },
            paged_events: match v.get("paged_events") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m.iter().map(|(k, x)| Ok((k.into(), PagedRun::from_value(x)?))).collect::<Result<_>>()?,
                Some(_) => return Err(bad("field \"paged_events\" must be a map")),
            },
            processed_edge_keys: str_set(req(v, "processed_edge_keys")?)?,
            node_suspensions: match v.get("node_suspensions") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m.iter().map(|(k, x)| Ok((k.into(), str_set(x)?))).collect::<Result<_>>()?,
                Some(_) => return Err(bad("field \"node_suspensions\" must be a map")),
            },
            consumed_events: match v.get("consumed_events") {
                None => BTreeMap::new(),
                Some(Value::Map(m)) => m.iter().map(|(k, x)| Ok((k.into(), str_set(x)?))).collect::<Result<_>>()?,
                Some(_) => return Err(bad("field \"consumed_events\" must be a map")),
            },
            terminal_outcome: opt_str(v, "terminal_outcome")?,
            blocked_milestones: match v.get("blocked_milestones") {
                None => BTreeSet::new(),
                Some(x) => str_set(x)?,
            },
            created_tick: opt_int(v, "created_tick")?.unwrap_or(0),
            eligible_since: match v.get("eligible_since") {
                None => BTreeMap::new(),
                Some(x) => ints_back(x)?,
            },
        })
    }
}
