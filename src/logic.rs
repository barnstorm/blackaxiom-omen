//! Three-valued Kleene logic, typed condition expression tree, pure evaluation,
//! and static contradiction detection (spec 9, 25.1, AT-03, AT-04, AT-35).

use crate::provider::WorldView;
use crate::state::{GraphInstance, ObligationStatus};
use nexus::{Tick, Value};
use std::collections::BTreeMap;

/// Three-valued truth type (spec 9.1, AT-03).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriBool {
    True,
    False,
    Unknown,
}

impl TriBool {
    pub fn as_str(self) -> &'static str {
        match self {
            TriBool::True => "true",
            TriBool::False => "false",
            TriBool::Unknown => "unknown",
        }
    }

    pub fn not(self) -> TriBool {
        match self {
            TriBool::True => TriBool::False,
            TriBool::False => TriBool::True,
            TriBool::Unknown => TriBool::Unknown,
        }
    }

    /// Empty `all` returns True; False if any operand is False; True if all True; Unknown otherwise.
    pub fn all(vals: impl IntoIterator<Item = TriBool>) -> TriBool {
        let mut saw_unknown = false;
        for v in vals {
            match v {
                TriBool::False => return TriBool::False,
                TriBool::Unknown => saw_unknown = true,
                TriBool::True => {}
            }
        }
        if saw_unknown { TriBool::Unknown } else { TriBool::True }
    }

    /// Empty `any` returns False; True if any operand is True; False if all False; Unknown otherwise.
    pub fn any(vals: impl IntoIterator<Item = TriBool>) -> TriBool {
        let mut saw_unknown = false;
        for v in vals {
            match v {
                TriBool::True => return TriBool::True,
                TriBool::Unknown => saw_unknown = true,
                TriBool::False => {}
            }
        }
        if saw_unknown { TriBool::Unknown } else { TriBool::False }
    }
}

/// Consumption/matching scope for contextual event conditions (spec 9.3, OM-03.T1–T2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EventScope {
    /// Any matching event in the world stream.
    #[default]
    Global,
    /// Only events whose subject/actor/payload matches this instance's bound context entities or instance id.
    Instance,
    /// Only events whose subject/actor/payload matches the entity bound to `role_id` in this instance.
    Role,
}

/// Typed condition expression tree. Arbitrary text is never executed as code (spec 9.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CondExpr {
    Lit(TriBool),
    All(Vec<CondExpr>),
    Any(Vec<CondExpr>),
    Not(Box<CondExpr>),
    EntityAvailable { role: String },
    EntityAttrEquals { role: String, key: String, value: Value },
    RelationshipAtLeast { source_role: String, target_role: String, dimension: String, min_value: i64 },
    ObserverKnows { observer_role: String, fact_id: String },
    WorldFactEquals { key: String, value: Value },
    EventOccurred { event_type: String },
    /// Contextual event predicate with global, instance, or role scope and optional payload equality checks (spec 9.3, OM-03.T1).
    EventMatched {
        event_type: String,
        scope: EventScope,
        role_id: Option<String>,
        payload_equals: BTreeMap<nexus::Text, Value>,
        /// The consumption scope, when the condition is a historical trigger (spec 9.3: "store the event ID and
        /// consumption scope"): an event that authorized a selection is recorded under this name in the instance and
        /// does not satisfy the condition again. With none, the condition reads whether a matching event was seen.
        consume: Option<String>,
    },
    /// A world event of this type was seen within the last `ticks` ticks (0: at the current world tick). The
    /// time-window predicate a recurring node needs: "a hanging this week", not "a hanging ever" (spec 9.2, 10).
    EventWithin { event_type: String, ticks: Tick },
    NodeOutcomeIs { node_id: String, outcome_id: String },
    GateActive { gate_id: String },
    ObligationIs { obligation_def_id: String, status: ObligationStatus },
    /// The most recently opened obligation of this definition has this status: the "latest matching occurrence"
    /// correlation rule for repeated nodes (spec 10). False when none has been opened.
    LatestObligationIs { obligation_def_id: String, status: ObligationStatus },
    AllObligationsDisposed,
    HasAssertion { proposition: String },
    AudienceDisclosed { audience_id: String, content_ref: String },
    TickAtLeast(Tick),
    RequestResultIs { expected: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafTrace {
    pub predicate: String,
    pub value: TriBool,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalResult {
    pub value: TriBool,
    pub leaves: Vec<LeafTrace>,
}

/// The payload fields that name an entity an event is about, beside its actor and its subjects.
pub(crate) const MENTION_PAYLOAD_KEYS: [&str; 4] = ["subject", "actor", "target", "entity"];

/// Whether an event is about `entity`: its actor, one of its subjects, or the entity one of
/// [`MENTION_PAYLOAD_KEYS`] names. The one rule for a contextual event condition and for the routing index that
/// brings the event to the instances it could satisfy (spec 9.3).
pub(crate) fn event_mentions(actor_id: Option<&str>, subject_ids: &[String], payload: &Value, entity: &str) -> bool {
    actor_id == Some(entity) || subject_ids.iter().any(|s| s == entity) || MENTION_PAYLOAD_KEYS.iter().any(|k| payload.get(k).and_then(Value::as_str) == Some(entity))
}

/// What an instance-scoped event condition of `inst` is about: the instance itself, by its id, and the entities
/// its context names. The context is the instance's from its creation and does not change (spec 11.1 step 1).
pub(crate) fn instance_event_targets(inst: &GraphInstance) -> impl Iterator<Item = &str> {
    std::iter::once(inst.instance_id.as_str()).chain(inst.context.values().filter_map(Value::as_str))
}

/// Pure, deterministic, side-effect-free condition evaluator (spec 9.2, AT-41).
pub fn evaluate_cond(
    expr: &CondExpr,
    world: &dyn WorldView,
    inst: &GraphInstance,
    bindings: &BTreeMap<String, Vec<String>>,
    request_status: Option<&str>,
) -> EvalResult {
    let mut leaves = Vec::new();
    let val = eval_rec(expr, world, inst, bindings, request_status, &mut leaves);
    EvalResult { value: val, leaves }
}

/// The recorded events an `event_matched` condition matches, less those already consumed under `consume`, and the
/// next event of each run of events left in the world's journal that it matches (`GraphInstance::paged_events`,
/// never consumed: a run's events are taken in only to be consumed); `None` when the role it reads is not bound.
fn matching_events<'a>(
    event_type: &'a str,
    scope: EventScope,
    role_id: Option<&'a str>,
    payload_equals: &'a BTreeMap<nexus::Text, Value>,
    consume: Option<&'a str>,
    inst: &'a GraphInstance,
    bindings: &'a BTreeMap<String, Vec<String>>,
) -> Option<impl Iterator<Item = &'a crate::state::MatchedEvent> + 'a> {
    let entities: Option<Vec<&str>> = match scope {
        EventScope::Global => Some(Vec::new()),
        EventScope::Instance => Some(instance_event_targets(inst).collect()),
        EventScope::Role => {
            let list: Option<Vec<&str>> = role_id.and_then(|rid| {
                bindings
                    .get(rid)
                    .map(|v| v.iter().map(String::as_str).collect::<Vec<_>>())
                    .or_else(|| inst.bindings.get(rid).map(|b| b.entities.iter().map(String::as_str).collect::<Vec<_>>()))
            });
            Some(list.filter(|l| !l.is_empty())?)
        }
    };
    let entities = entities?;
    let consumed = consume.and_then(|c| inst.consumed_events.get(c));
    Some(inst.matched_events.iter().chain(inst.paged_events.values().map(|r| &r.next)).filter(move |ev| {
        ev.event_type == event_type
            && payload_equals.iter().all(|(k, expected)| ev.payload.get(k) == Some(expected))
            && (scope == EventScope::Global || entities.iter().any(|e| event_mentions(ev.actor_id.as_deref(), &ev.subject_ids, &ev.payload, e)))
            && consumed.map_or(true, |c| !c.contains(&ev.event_id))
    }))
}

/// What a selection on `expr` consumes (spec 9.3, AT-07): for each `event_matched` condition with a consumption scope
/// that holds outside a negation, its scope and the earliest matching event not yet consumed there, by its sequence
/// in the world's journal (records restored without one come first, in the order recorded). The caller records them,
/// so that each event authorizes one selection in its scope; an event that is the next of a run left in the world's
/// journal is taken into the records first.
pub fn events_to_consume(expr: &CondExpr, inst: &GraphInstance, bindings: &BTreeMap<String, Vec<String>>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    fn walk(e: &CondExpr, inst: &GraphInstance, bindings: &BTreeMap<String, Vec<String>>, out: &mut Vec<(String, String)>) {
        match e {
            CondExpr::All(xs) | CondExpr::Any(xs) => xs.iter().for_each(|x| walk(x, inst, bindings, out)),
            CondExpr::EventMatched { event_type, scope, role_id, payload_equals, consume: Some(c) } => {
                if let Some(first) = matching_events(event_type, *scope, role_id.as_deref(), payload_equals, Some(c), inst, bindings).and_then(|it| it.min_by_key(|ev| ev.sequence)) {
                    out.push((c.clone(), first.event_id.clone()));
                }
            }
            _ => {}
        }
    }
    walk(expr, inst, bindings, &mut out);
    out
}

fn role_first<'a>(bindings: &'a BTreeMap<String, Vec<String>>, role: &str) -> Option<&'a str> {
    bindings.get(role).and_then(|v| v.first()).map(String::as_str)
}

fn eval_rec(
    expr: &CondExpr,
    world: &dyn WorldView,
    inst: &GraphInstance,
    bindings: &BTreeMap<String, Vec<String>>,
    request_status: Option<&str>,
    leaves: &mut Vec<LeafTrace>,
) -> TriBool {
    match expr {
        CondExpr::Lit(b) => *b,
        CondExpr::All(args) => TriBool::all(args.iter().map(|a| eval_rec(a, world, inst, bindings, request_status, leaves))),
        CondExpr::Any(args) => TriBool::any(args.iter().map(|a| eval_rec(a, world, inst, bindings, request_status, leaves))),
        CondExpr::Not(inner) => eval_rec(inner, world, inst, bindings, request_status, leaves).not(),
        CondExpr::EntityAvailable { role } => {
            let v = match role_first(bindings, role) {
                None => TriBool::Unknown,
                Some(ent) => match world.entity_available(ent) {
                    Some(true) => TriBool::True,
                    Some(false) => TriBool::False,
                    None => TriBool::Unknown,
                },
            };
            leaves.push(LeafTrace { predicate: format!("available({role})"), value: v, reason: format!("role {role} availability = {}", v.as_str()) });
            v
        }
        CondExpr::EntityAttrEquals { role, key, value } => {
            let v = match role_first(bindings, role) {
                None => TriBool::Unknown,
                Some(ent) => match world.entity_attr(ent, key) {
                    None | Some(Value::Unknown) => TriBool::Unknown,
                    Some(actual) => if actual == *value { TriBool::True } else { TriBool::False },
                },
            };
            leaves.push(LeafTrace { predicate: format!("attr({role}.{key})"), value: v, reason: format!("attr check = {}", v.as_str()) });
            v
        }
        CondExpr::RelationshipAtLeast { source_role, target_role, dimension, min_value } => {
            let v = match (role_first(bindings, source_role), role_first(bindings, target_role)) {
                (Some(src), Some(dst)) => match world.relationship(src, dst, dimension) {
                    Some(val) => if val >= *min_value { TriBool::True } else { TriBool::False },
                    None => TriBool::Unknown,
                },
                _ => TriBool::Unknown,
            };
            leaves.push(LeafTrace {
                predicate: format!("rel({source_role}->{target_role}.{dimension}>={min_value})"),
                value: v,
                reason: format!("relationship check = {}", v.as_str()),
            });
            v
        }
        CondExpr::ObserverKnows { observer_role, fact_id } => {
            let v = match role_first(bindings, observer_role) {
                None => TriBool::Unknown,
                Some(obs) => match world.observer_knows(obs, fact_id) {
                    Some(true) => TriBool::True,
                    Some(false) => TriBool::False,
                    None => TriBool::Unknown,
                },
            };
            leaves.push(LeafTrace { predicate: format!("knows({observer_role},{fact_id})"), value: v, reason: format!("belief check = {}", v.as_str()) });
            v
        }
        CondExpr::WorldFactEquals { key, value } => {
            let v = match world.fact(key) {
                None | Some(Value::Unknown) => TriBool::Unknown,
                Some(actual) => if actual == *value { TriBool::True } else { TriBool::False },
            };
            leaves.push(LeafTrace { predicate: format!("fact({key})"), value: v, reason: format!("world fact = {}", v.as_str()) });
            v
        }
        CondExpr::EventOccurred { event_type } => {
            let v = if inst.seen_event_types.contains(event_type) { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: format!("event({event_type})"), value: v, reason: format!("event seen = {}", v.as_str()) });
            v
        }
        CondExpr::EventMatched { event_type, scope, role_id, payload_equals, consume } => {
            let v = match matching_events(event_type, *scope, role_id.as_deref(), payload_equals, consume.as_deref(), inst, bindings) {
                None => TriBool::Unknown,
                Some(mut hits) => {
                    // A seen type stands for an event of it when nothing narrows the match; a consumed scope counts
                    // events by id, so only a record will do.
                    let seen = *scope == EventScope::Global && payload_equals.is_empty() && consume.is_none() && inst.seen_event_types.contains(event_type);
                    if hits.next().is_some() || seen { TriBool::True } else { TriBool::False }
                }
            };
            leaves.push(LeafTrace {
                predicate: format!("event_matched({event_type},{scope:?},{role_id:?})"),
                value: v,
                reason: format!("contextual event match = {}", v.as_str()),
            });
            v
        }
        CondExpr::NodeOutcomeIs { node_id, outcome_id } => {
            let matched = inst.occurrences.values().any(|o| o.node_id == *node_id && o.outcome_id.as_deref() == Some(outcome_id.as_str()));
            let v = if matched { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: format!("outcome({node_id}=={outcome_id})"), value: v, reason: format!("outcome check = {}", v.as_str()) });
            v
        }
        CondExpr::GateActive { gate_id } => {
            let v = if inst.active_gates.contains(gate_id) { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: format!("gate({gate_id})"), value: v, reason: format!("gate active = {}", v.as_str()) });
            v
        }
        CondExpr::EventWithin { event_type, ticks } => {
            let v = match inst.event_last_tick.get(event_type) {
                Some(t) if world.tick() - *t <= *ticks => TriBool::True,
                _ => TriBool::False,
            };
            leaves.push(LeafTrace { predicate: format!("event_within({event_type}, {ticks})"), value: v, reason: format!("last seen at {:?}", inst.event_last_tick.get(event_type)) });
            v
        }
        CondExpr::LatestObligationIs { obligation_def_id, status } => {
            let latest = inst.obligations.values().filter(|o| o.definition_id == *obligation_def_id).max_by(|a, b| (a.created_tick, &a.obligation_id).cmp(&(b.created_tick, &b.obligation_id)));
            let v = if latest.map_or(false, |o| o.status == *status) { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: format!("latest_obligation({obligation_def_id}=={})", status.as_str()), value: v, reason: format!("latest = {:?}", latest.map(|o| o.status.as_str())) });
            v
        }
        CondExpr::ObligationIs { obligation_def_id, status } => {
            let matched = inst.obligations.values().any(|o| o.definition_id == *obligation_def_id && o.status == *status);
            let v = if matched { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: format!("obligation({obligation_def_id}=={})", status.as_str()), value: v, reason: format!("obligation = {}", v.as_str()) });
            v
        }
        CondExpr::AllObligationsDisposed => {
            let all_closed = inst.obligations.values().all(|o| !o.closure_required || o.status.is_terminal());
            let v = if all_closed { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: "all_obligations_disposed".into(), value: v, reason: format!("all disposed = {}", v.as_str()) });
            v
        }
        CondExpr::HasAssertion { proposition } => {
            let has = inst.assertions.values().any(|a| a.proposition == *proposition && a.active);
            let v = if has { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: format!("assertion({proposition})"), value: v, reason: format!("assertion = {}", v.as_str()) });
            v
        }
        CondExpr::AudienceDisclosed { audience_id, content_ref } => {
            let has = inst.disclosures.iter().any(|d| d.audience_id == *audience_id && d.content_ref == *content_ref && d.acknowledged);
            let v = if has { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: format!("disclosed({audience_id},{content_ref})"), value: v, reason: format!("disclosed = {}", v.as_str()) });
            v
        }
        CondExpr::TickAtLeast(t) => {
            let v = if world.tick() >= *t { TriBool::True } else { TriBool::False };
            leaves.push(LeafTrace { predicate: format!("tick>={t}"), value: v, reason: format!("tick {} >= {t}", world.tick()) });
            v
        }
        CondExpr::RequestResultIs { expected } => {
            let v = match request_status {
                None => TriBool::Unknown,
                Some(actual) => if actual == expected { TriBool::True } else { TriBool::False },
            };
            leaves.push(LeafTrace { predicate: format!("request_result=={expected}"), value: v, reason: format!("request result = {request_status:?}") });
            v
        }
    }
}

/// Whether `expr` queries world state (`EntityAvailable`, `EntityAttrEquals`, `RelationshipAtLeast`,
/// `ObserverKnows`, `WorldFactEquals`) and therefore requires a live world frontier for evaluation (spec 16.1 step 7).
pub fn reads_world(expr: &CondExpr) -> bool {
    match expr {
        CondExpr::All(args) | CondExpr::Any(args) => args.iter().any(reads_world),
        CondExpr::Not(inner) => reads_world(inner),
        CondExpr::EntityAvailable { .. }
        | CondExpr::EntityAttrEquals { .. }
        | CondExpr::RelationshipAtLeast { .. }
        | CondExpr::ObserverKnows { .. }
        | CondExpr::WorldFactEquals { .. } => true,
        _ => false,
    }
}

/// Static contradiction detector for `All([...])` containing `P` and `Not(P)` or `Lit(False)` (spec 25.1, AT-35).
pub fn is_statically_contradictory(expr: &CondExpr) -> bool {
    match expr {
        CondExpr::Lit(TriBool::False) => true,
        CondExpr::Not(inner) if **inner == CondExpr::Lit(TriBool::True) => true,
        CondExpr::All(args) => {
            if args.iter().any(is_statically_contradictory) {
                return true;
            }
            for a in args {
                if let CondExpr::Not(inner) = a {
                    if args.iter().any(|b| b == inner.as_ref()) {
                        return true;
                    }
                }
            }
            false
        }
        _ => false,
    }
}
