//! Routing of committed world events to the graph instances they can matter to, and the record of which
//! candidates are stale (spec 9.3: "Index predicates by dependencies. On a committed event, mark affected
//! expressions dirty."; spec 28; AT-06).
//!
//! Everything here is derived from the content pack and the instances: nothing is state, nothing is in a
//! checkpoint or a state hash (spec 6: "Exclude caches ... from semantic state hashes"), and a restored domain
//! builds it again (spec 27.3 step 4: "Rebuild derived indexes").
//!
//! One rule says what an event leaves in an instance ([`deliver`]). Two paths apply it: the index finds the
//! instances an event can reach and puts it to those; the full scan puts every event to every instance. The domain
//! takes one or the other by `DomainConfig::indexed_routing`, and `tests/routing_perf.rs` holds them to the same
//! selections and the same state hash.
//!
//! What an event leaves in an instance:
//!
//! - its type in `seen_event_types`, for every instance, whatever its conditions name;
//! - the tick in `event_last_tick`, when a condition of the instance's graph names the type without a context
//!   (`event_occurred`, `event_within`, a global `event_matched`);
//! - a record in `matched_events`, when an `event_matched` condition of the graph could ever be satisfied by it:
//!   the type is the condition's, and for a condition in a context the event is about that context. An instance's
//!   context does not change, so an event about anything else can never satisfy an instance-scoped condition. A
//!   role's entity can change (a dynamic role is bound later, a host gives a role to someone else), so a
//!   role-scoped condition keeps every event of its type, unless nothing can rebind the role (a fixed or context
//!   role that forbids replacement), when only events about its one entity are kept.
//!
//!   An instance keeps one record of each kind of event its conditions can tell apart ([`signature`]): the same
//!   type, actor and subjects, and the same values of the payload fields an `event_matched` condition of the graph
//!   on the type reads, and of the fields that name the entity an event is about. A condition that does not consume
//!   reads only whether a matching event exists, so one record of each kind answers it as every one would. An event
//!   a consuming condition (`consume`) could take authorizes a selection of its own (spec 9.3, AT-07): it is pending
//!   work until it is consumed. Of a kind the instance keeps a record of already, such events are not kept one by
//!   one: the instance keeps the earliest in full and counts the rest, which stay in the world's journal up to the
//!   latest one's sequence ([`crate::state::PagedRun`]). When a selection takes the earliest, the next is read back
//!   from the world's journal ([`EventIndex::following`]). Every one is taken once, in the world's order, as if each
//!   had been kept. This is what bounds an instance's history by what its conditions can tell apart and not by how
//!   many events it has seen or has still to take (spec 9.3: "For a historical event trigger, store the event ID and
//!   consumption scope"; 28: "Bound memory use with paged journal storage and indexes").
//!
//! An instance that has ended keeps what it has and takes no tick and no record.

use crate::logic::{event_mentions, instance_event_targets, CondExpr, EventScope, MENTION_PAYLOAD_KEYS};
use crate::provider::WorldView;
use crate::schema::{ContentPack, GraphDef, RoleMode};
use crate::state::{GraphInstance, InstanceStatus, MatchedEvent, PagedRun};
use nexus::{ErrorCode, Event, NexusError, Result, SharedMap, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The context a condition on a world event asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LeafScope {
    Global,
    Instance,
    Role(String),
}

/// What an event that reaches a condition makes stale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LeafTarget {
    /// The candidate of one node: the condition is in its eligibility or in a constraint on it.
    Node(String),
    /// Every node's candidate: the condition is in a constraint on the whole graph.
    AllNodes,
    /// The graph's completion.
    Completion,
    /// Nothing the scheduler evaluates: an outcome or an invalidation condition, read when its occurrence is.
    StateOnly,
}

/// One condition leaf on a world event type, as routing sees it.
#[derive(Clone, Debug)]
pub(crate) struct EventLeaf {
    pub scope: LeafScope,
    /// The leaf reads the events kept in `matched_events` (`event_matched`).
    pub keeps_record: bool,
    /// For a consuming `event_matched`, the payload it asks for: an event with that payload is kept as its own
    /// record. `None` for a leaf that consumes nothing.
    pub consume_filter: Option<BTreeMap<nexus::Text, Value>>,
    pub target: LeafTarget,
}

/// What a graph definition's conditions depend on: the world events, by type, and the nodes whose candidates
/// depend on what the domain is not told has changed.
#[derive(Clone, Debug, Default)]
pub(crate) struct GraphSubscriptions {
    pub leaves: BTreeMap<String, Vec<EventLeaf>>,
    /// Nodes whose candidate depends on the world, the clock or a choice: a world predicate, a time predicate, a
    /// cooldown, a role that is a choice among the world's entities (a required fact is asked of those) or whose
    /// entity must be available. The provider gives no dependency information for these, so they are evaluated in
    /// every round (spec 9.3: "Perform a full invalidation when a provider cannot supply reliable dependency
    /// information").
    pub volatile_nodes: BTreeSet<String>,
    pub completion_volatile: bool,
    /// Event type -> the payload fields an `event_matched` condition on it reads (`payload_equals`): with the
    /// fields that name the entity an event is about, what tells two events of the type apart.
    pub payload_keys: BTreeMap<String, BTreeSet<String>>,
}

impl GraphSubscriptions {
    pub fn from_graph(g: &GraphDef) -> Self {
        let mut s = GraphSubscriptions::default();
        for (nid, n) in &g.nodes {
            let mut volatile = n.repeat.cooldown_ticks > 0;
            volatile |= s.scan(&n.eligibility, &LeafTarget::Node(nid.clone()));
            for role_id in &n.roles {
                volatile |= g.roles.get(role_id).map_or(false, |r| {
                    matches!(r.mode, RoleMode::Dynamic | RoleMode::Collective)
                        || r.require_available
                        || r.required_fact.is_some()
                        || !r.entity_type.is_empty()
                });
            }
            if let Some(invalidation) = &n.invalidation {
                s.scan(&invalidation.when, &LeafTarget::StateOnly);
            }
            // A deadline that counts from an event reads the tick the event was last committed at.
            if let Some(event_type) = &n.timeout_after_event {
                s.leaves.entry(event_type.clone()).or_default().push(EventLeaf { scope: LeafScope::Global, keeps_record: false, consume_filter: None, target: LeafTarget::StateOnly });
            }
            for o in &n.outcomes {
                s.scan(&o.when, &LeafTarget::StateOnly);
            }
            if volatile {
                s.volatile_nodes.insert(nid.clone());
            }
        }
        // A dependency edge that reads the other instances of the graph is not told when they change: its target is
        // read in every round, as a node that depends on the world is.
        for e in g.edges.iter().filter(|e| e.instance_scope == crate::schema::EdgeScope::Graph && !e.kind.is_effect()) {
            s.volatile_nodes.insert(e.target_node.clone());
        }
        for (nid, n) in &g.nodes {
            if g.effective_policy(n) == crate::schema::ControlPolicy::Scripted {
                s.volatile_nodes.insert(nid.clone());
            }
        }
        for c in &g.constraints {
            let exp_volatile = c.expires_at_tick.is_some();
            if c.evaluation_phase == crate::schema::ConstraintPhase::Completion {
                if s.scan(&c.condition, &LeafTarget::Completion) || exp_volatile {
                    s.completion_volatile = true;
                }
            }
            match c.scope {
                crate::schema::ConstraintScope::Node => match &c.target_node {
                    Some(target) => {
                        if s.scan(&c.condition, &LeafTarget::Node(target.clone())) || exp_volatile {
                            s.volatile_nodes.insert(target.clone());
                        }
                    }
                    None => {
                        if s.scan(&c.condition, &LeafTarget::AllNodes) || exp_volatile {
                            s.volatile_nodes.extend(g.nodes.keys().cloned());
                        }
                    }
                },
                crate::schema::ConstraintScope::Arc => {
                    let targets: Vec<String> = g
                        .nodes
                        .iter()
                        .filter(|(_, n)| c.target_arc.as_deref().map_or(true, |a| n.arc_id == a))
                        .map(|(nid, _)| nid.clone())
                        .collect();
                    let cond_vol = s.scan(&c.condition, &LeafTarget::AllNodes);
                    if cond_vol || exp_volatile {
                        s.volatile_nodes.extend(targets);
                    }
                }
                crate::schema::ConstraintScope::Instance | crate::schema::ConstraintScope::Domain => match &c.target_node {
                    Some(target) => {
                        if s.scan(&c.condition, &LeafTarget::Node(target.clone())) || exp_volatile {
                            s.volatile_nodes.insert(target.clone());
                        }
                    }
                    None => {
                        if s.scan(&c.condition, &LeafTarget::AllNodes) || exp_volatile {
                            s.volatile_nodes.extend(g.nodes.keys().cloned());
                        }
                    }
                },
            }
        }
        // A group that counts the outcomes of every instance of the graph, or has an evaluation deadline, is read in every round.
        let shared_groups = g
            .outcome_groups
            .iter()
            .any(|grp| grp.resolution_scope == crate::schema::ResolutionScope::Graph || grp.deadline_ticks.is_some());
        s.completion_volatile |= s.scan(&g.completion_condition, &LeafTarget::Completion) || shared_groups;
        s
    }

    /// Records the event leaves of a condition for `target`. Returns whether the condition reads the world or the
    /// clock.
    fn scan(&mut self, c: &CondExpr, target: &LeafTarget) -> bool {
        let leaf = |s: &mut Self, event_type: &String, scope: LeafScope, keeps_record: bool, consume_filter: Option<BTreeMap<nexus::Text, Value>>| {
            s.leaves.entry(event_type.clone()).or_default().push(EventLeaf { scope, keeps_record, consume_filter, target: target.clone() });
        };
        match c {
            CondExpr::All(args) | CondExpr::Any(args) => args.iter().fold(false, |volatile, a| self.scan(a, target) || volatile),
            CondExpr::Not(inner) => self.scan(inner, target),
            CondExpr::EventOccurred { event_type } => {
                leaf(self, event_type, LeafScope::Global, false, None);
                false
            }
            CondExpr::EventWithin { event_type, .. } => {
                leaf(self, event_type, LeafScope::Global, false, None);
                true
            }
            CondExpr::EventMatched { event_type, scope, role_id, payload_equals, consume } => {
                let scope = match scope {
                    EventScope::Global => LeafScope::Global,
                    EventScope::Instance => LeafScope::Instance,
                    EventScope::Role => LeafScope::Role(role_id.clone().unwrap_or_default()),
                };
                self.payload_keys.entry(event_type.clone()).or_default().extend(payload_equals.keys().map(|k| k.to_string()));
                leaf(self, event_type, scope, true, consume.as_ref().map(|_| payload_equals.clone()));
                false
            }
            CondExpr::EntityAvailable { .. }
            | CondExpr::EntityAttrEquals { .. }
            | CondExpr::RelationshipAtLeast { .. }
            | CondExpr::ObserverKnows { .. }
            | CondExpr::WorldFactEquals { .. }
            | CondExpr::TickAtLeast(_) => true,
            CondExpr::Lit(_)
            | CondExpr::NodeOutcomeIs { .. }
            | CondExpr::GateActive { .. }
            | CondExpr::ObligationIs { .. }
            | CondExpr::LatestObligationIs { .. }
            | CondExpr::AllObligationsDisposed
            | CondExpr::HasAssertion { .. }
            | CondExpr::AudienceDisclosed { .. }
            | CondExpr::RequestResultIs { .. } => false,
        }
    }

    fn has_volatile_node(&self) -> bool {
        !self.volatile_nodes.is_empty()
    }
}

/// Who a role can ever be bound to in an instance.
enum RoleReach<'a> {
    /// Anyone: the role is bound by a choice, inherited, or a host may give it to another entity.
    Open,
    /// One entity and no other, or nobody (a context role whose key the context does not hold).
    Pinned(Option<&'a str>),
}

fn role_reach<'a>(graph: &'a GraphDef, inst: &'a GraphInstance, role_id: &str) -> RoleReach<'a> {
    match graph.roles.get(role_id) {
        Some(r) if !r.replacement_allowed => match &r.mode {
            RoleMode::Fixed(entity) => RoleReach::Pinned(Some(entity.as_str())),
            RoleMode::Context(key) => RoleReach::Pinned(inst.context.get(key.as_str()).and_then(Value::as_str)),
            RoleMode::Dynamic | RoleMode::Inherited { .. } | RoleMode::Collective => RoleReach::Open,
        },
        _ => RoleReach::Open,
    }
}

fn mentions(ev: &Event, entity: &str) -> bool {
    event_mentions(ev.actor_id.as_deref(), &ev.subject_ids, &ev.payload, entity)
}

/// Whether `ev` can ever satisfy `leaf` in `inst`, as far as its context goes (its type is the leaf's already).
fn leaf_reached(leaf: &EventLeaf, graph: &GraphDef, inst: &GraphInstance, ev: &Event) -> bool {
    match &leaf.scope {
        LeafScope::Global => true,
        LeafScope::Instance => instance_event_targets(inst).any(|t| mentions(ev, t)),
        LeafScope::Role(role_id) => match role_reach(graph, inst, role_id) {
            RoleReach::Open => true,
            RoleReach::Pinned(Some(entity)) => mentions(ev, entity),
            RoleReach::Pinned(None) => false,
        },
    }
}

/// The records an instance keeps, by event id (an event is recorded once, spec 19.1 step 3) and by what its
/// conditions can tell of an event ([`signature`]). Derived from `matched_events`.
#[derive(Clone, Debug, Default)]
pub(crate) struct KeptRecords {
    ids: BTreeSet<String>,
    signatures: BTreeSet<String>,
}

impl KeptRecords {
    fn of(subs: Option<&GraphSubscriptions>, inst: &GraphInstance) -> Self {
        let mut kept = KeptRecords::default();
        for m in &inst.matched_events {
            kept.ids.insert(m.event_id.clone());
            if let Some(subs) = subs {
                kept.signatures.insert(signature(subs, &m.event_type, m.actor_id.as_deref(), &m.subject_ids, &m.payload));
            }
        }
        kept
    }
}

/// What the conditions of a graph can tell of an event of a type: its type, actor and subjects, and the values of
/// the payload fields they read and of those that name the entity an event is about. Two events with the same
/// signature satisfy the same non-consuming conditions.
fn signature(subs: &GraphSubscriptions, event_type: &str, actor: Option<&str>, subjects: &[String], payload: &Value) -> String {
    let read = subs.payload_keys.get(event_type);
    let fields: BTreeMap<nexus::Text, Value> = MENTION_PAYLOAD_KEYS
        .iter()
        .copied()
        .chain(read.into_iter().flatten().map(String::as_str))
        .filter_map(|k| payload.get(k).map(|v| (k.into(), v.clone())))
        .collect();
    nexus::json::encode(&Value::List(vec![
        event_type.into(),
        actor.map_or(Value::Null, Value::from),
        Value::List(subjects.iter().map(|s| s.as_str().into()).collect()),
        Value::Map(fields.into()),
    ]))
}

/// Whether `ev` reaches a condition of `inst` that keeps records, and whether one that consumes could take it.
fn reach(inst: &GraphInstance, graph: &GraphDef, leaves: &[EventLeaf], ev: &Event) -> (bool, bool) {
    let (mut record, mut consumable) = (false, false);
    for leaf in leaves {
        if leaf_reached(leaf, graph, inst, ev) {
            record |= leaf.keeps_record;
            consumable |= leaf.consume_filter.as_ref().map_or(false, |wanted| wanted.iter().all(|(k, v)| ev.payload.get(k) == Some(v)));
        }
    }
    (record, consumable)
}

fn record_of(ev: &Event) -> MatchedEvent {
    MatchedEvent {
        event_id: ev.event_id.clone(),
        event_type: ev.event_type.clone(),
        tick: ev.tick,
        actor_id: ev.actor_id.clone(),
        subject_ids: ev.subject_ids.clone(),
        payload: ev.payload.clone(),
        sequence: ev.sequence,
    }
}

/// The rule: what `ev` leaves in a live instance, beside its type. `kept` holds what the instance has a record of.
/// `stale` is told each target the event reached.
fn deliver(inst: &mut GraphInstance, graph: &GraphDef, subs: &GraphSubscriptions, ev: &Event, kept: &mut KeptRecords, mut stale: impl FnMut(&LeafTarget)) {
    let Some(leaves) = subs.leaves.get(&ev.event_type) else {
        return;
    };
    let mut tick = false;
    for leaf in leaves {
        if leaf_reached(leaf, graph, inst, ev) {
            tick |= leaf.scope == LeafScope::Global;
            stale(&leaf.target);
        }
    }
    let (record, consumable) = reach(inst, graph, leaves, ev);
    if tick {
        match inst.event_last_tick.get_mut(&ev.event_type) {
            Some(last) => *last = ev.tick,
            None => {
                inst.event_last_tick.insert(ev.event_type.clone(), ev.tick);
            }
        }
    }
    if !record || kept.ids.contains(&ev.event_id) {
        return;
    }
    let sig = signature(subs, &ev.event_type, ev.actor_id.as_deref(), &ev.subject_ids, &ev.payload);
    // Events of a kind already left in the world's journal: counted, once each (an event at or before the run's
    // last sequence has been counted).
    if let Some(run) = inst.paged_events.get_mut(&sig) {
        if consumable && ev.sequence > run.last_sequence {
            run.count += 1;
            run.last_sequence = ev.sequence;
        }
        return;
    }
    if kept.signatures.insert(sig.clone()) {
        // The first of its kind: kept in full.
        kept.ids.insert(ev.event_id.clone());
        inst.matched_events.push(record_of(ev));
    } else if consumable {
        // A kind the instance has a record of, which a consuming condition could take: the earliest of a run left in
        // the world's journal. An event of a kept kind that no consuming condition can take adds nothing.
        inst.paged_events.insert(sig, PagedRun { next: record_of(ev), count: 1, last_sequence: ev.sequence });
    }
}

/// The reason a candidate that passed every check of its own is left for a later round or epoch (spec 15.2 steps
/// 6 and 8): another occurrence holds one of its exclusion keys, or the epoch's budget is spent.
pub(crate) const EXCLUSION_RESERVED: &str = "EXCLUSION_RESERVED";
pub(crate) const WORK_LIMIT_REACHED: &str = "WORK_LIMIT_REACHED";

/// One instance's part of a round: every node, or the nodes named.
pub(crate) type RoundPlan = Vec<(String, Option<Vec<String>>)>;

/// The index: which instances an event can reach, which candidates are stale, and why each node the scheduler last
/// looked at was left unselected.
#[derive(Clone, Debug, Default)]
pub(crate) struct EventIndex {
    subs: BTreeMap<String, GraphSubscriptions>,
    /// Event type -> the live instances every event of the type reaches.
    by_type: BTreeMap<String, BTreeSet<String>>,
    /// Event type -> entity -> the live instances an event of the type about that entity reaches.
    by_type_entity: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    /// Event type -> the declared graph triggers on it, as `(priority, graph, trigger)`.
    pub triggers_by_type: BTreeMap<String, Vec<(i64, String, String)>>,
    /// The declared graph triggers on a world condition alone.
    pub condition_triggers: Vec<(i64, String, String)>,
    /// Every instance the index was told of, in the order told.
    known: Vec<String>,
    /// Event type -> how many of `known` have it in `seen_event_types`: all before this position do.
    type_seen_by: BTreeMap<String, usize>,
    /// Instance -> the records it keeps.
    kept_event_ids: BTreeMap<String, KeptRecords>,
    /// Instances all of whose candidates are stale: their own state changed.
    dirty_all: BTreeSet<String>,
    /// Instance -> the nodes whose candidates are stale: an event reached a condition of theirs, or they were left
    /// eligible and unselected.
    dirty_nodes: BTreeMap<String, BTreeSet<String>>,
    /// Instances whose completion is to be looked at again.
    completion_dirty: BTreeSet<String>,
    volatile_instances: BTreeSet<String>,
    volatile_completions: BTreeSet<String>,
    /// Instance -> node -> why the node was not selected when the scheduler last evaluated it. A node that was
    /// selected, or has not been evaluated, has no entry.
    reasons: BTreeMap<String, BTreeMap<String, String>>,
}

impl EventIndex {
    pub fn from_pack(pack: &ContentPack) -> Self {
        let mut idx = EventIndex::default();
        let has_domain_constraints = pack.graphs.values().any(|g| {
            g.constraints.iter().any(|c| c.scope == crate::schema::ConstraintScope::Domain)
        });
        for (gid, g) in &pack.graphs {
            let mut sub = GraphSubscriptions::from_graph(g);
            if has_domain_constraints {
                sub.volatile_nodes.extend(g.nodes.keys().cloned());
                sub.completion_volatile = true;
            }
            idx.subs.insert(gid.clone(), sub);
            for t in &g.activation_triggers {
                let entry = (t.priority, gid.clone(), t.id.clone());
                match &t.event_type {
                    Some(event_type) => idx.triggers_by_type.entry(event_type.clone()).or_default().push(entry),
                    None => idx.condition_triggers.push(entry),
                }
            }
        }
        idx
    }

    /// The index keys an instance is reached by: `(event type, None)` for every event of the type,
    /// `(event type, Some(entity))` for the events of the type about the entity.
    fn keys(subs: &GraphSubscriptions, graph: &GraphDef, inst: &GraphInstance) -> BTreeSet<(String, Option<String>)> {
        let mut keys = BTreeSet::new();
        for (event_type, leaves) in &subs.leaves {
            for leaf in leaves {
                match &leaf.scope {
                    LeafScope::Global => {
                        keys.insert((event_type.clone(), None));
                    }
                    LeafScope::Instance => {
                        for t in instance_event_targets(inst) {
                            keys.insert((event_type.clone(), Some(t.to_string())));
                        }
                    }
                    LeafScope::Role(role_id) => match role_reach(graph, inst, role_id) {
                        RoleReach::Open => {
                            keys.insert((event_type.clone(), None));
                        }
                        RoleReach::Pinned(Some(entity)) => {
                            keys.insert((event_type.clone(), Some(entity.to_string())));
                        }
                        RoleReach::Pinned(None) => {}
                    },
                }
            }
        }
        keys
    }

    /// Takes an instance into the index: a new one, or each one of a restored domain. All its candidates are stale.
    pub fn add_instance(&mut self, pack: &ContentPack, inst: &GraphInstance) {
        let iid = &inst.instance_id;
        self.known.push(iid.clone());
        if inst.status.is_terminal() {
            return;
        }
        let (Some(subs), Some(graph)) = (self.subs.get(&inst.graph_id), pack.graphs.get(&inst.graph_id)) else {
            return;
        };
        for (event_type, entity) in Self::keys(subs, graph, inst) {
            match entity {
                None => self.by_type.entry(event_type).or_default().insert(iid.clone()),
                Some(entity) => self.by_type_entity.entry(event_type).or_default().entry(entity).or_default().insert(iid.clone()),
            };
        }
        if subs.has_volatile_node() {
            self.volatile_instances.insert(iid.clone());
        }
        if subs.completion_volatile {
            self.volatile_completions.insert(iid.clone());
        }
        self.kept_event_ids.insert(iid.clone(), KeptRecords::of(self.subs.get(&inst.graph_id), inst));
        self.touch(iid);
    }

    /// Takes an instance that has ended out of everything but the record that it exists.
    pub fn drop_instance(&mut self, pack: &ContentPack, inst: &GraphInstance) {
        let iid = &inst.instance_id;
        if let (Some(subs), Some(graph)) = (self.subs.get(&inst.graph_id), pack.graphs.get(&inst.graph_id)) {
            for (event_type, entity) in Self::keys(subs, graph, inst) {
                match entity {
                    None => {
                        if let Some(set) = self.by_type.get_mut(&event_type) {
                            set.remove(iid);
                        }
                    }
                    Some(entity) => {
                        if let Some(set) = self.by_type_entity.get_mut(&event_type).and_then(|m| m.get_mut(&entity)) {
                            set.remove(iid);
                        }
                    }
                }
            }
        }
        self.volatile_instances.remove(iid);
        self.volatile_completions.remove(iid);
        self.kept_event_ids.remove(iid);
        self.dirty_all.remove(iid);
        self.dirty_nodes.remove(iid);
        self.completion_dirty.remove(iid);
        self.reasons.remove(iid);
    }

    /// The run of `inst`'s paged events whose next event is `event_id`, by its kind.
    pub fn run_of<'a>(inst: &'a GraphInstance, event_id: &str) -> Option<&'a String> {
        inst.paged_events.iter().find(|(_, r)| r.next.event_id == event_id).map(|(k, _)| k)
    }

    /// The event of the run `kind` of `inst` that follows its next one, read back from the world's journal (spec 28:
    /// "paged journal storage"); `None` when the next is the run's last. Reads only. A journal that no longer holds it
    /// is `HISTORY_GAP` (spec 20: "A gap in the event stream shall stop progression until the adapter restores the
    /// missing inputs or a compatible checkpoint").
    pub fn following(&self, pack: &ContentPack, inst: &GraphInstance, kind: &str, world: &dyn WorldView) -> Result<Option<MatchedEvent>> {
        let run = inst.paged_events.get(kind).ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("instance {} has no paged run {kind}", inst.instance_id)))?;
        if run.count <= 1 {
            return Ok(None);
        }
        let (Some(subs), Some(graph)) = (self.subs.get(&inst.graph_id), pack.graphs.get(&inst.graph_id)) else {
            return Err(NexusError::new(ErrorCode::UnknownReference, format!("graph {} is not in the content", inst.graph_id)));
        };
        let missing = || {
            NexusError::new(ErrorCode::HistoryGap, format!("the world's journal no longer holds the events of instance {} after sequence {} up to {}", inst.instance_id, run.next.sequence, run.last_sequence))
                .with_details(Value::map([("cursor", (run.next.sequence as i64).into()), ("next_sequence", (run.last_sequence as i64).into())]))
        };
        let mut cursor = run.next.sequence;
        loop {
            let (events, next_cursor) = world.events_page_since(cursor)?;
            for ev in &events {
                if ev.sequence > run.last_sequence {
                    return Err(missing());
                }
                if let Some(leaves) = subs.leaves.get(&ev.event_type) {
                    if reach(inst, graph, leaves, ev) == (true, true) && signature(subs, &ev.event_type, ev.actor_id.as_deref(), &ev.subject_ids, &ev.payload) == kind {
                        return Ok(Some(record_of(ev)));
                    }
                }
            }
            if events.is_empty() || next_cursor <= cursor || next_cursor >= run.last_sequence {
                return Err(missing());
            }
            cursor = next_cursor;
        }
    }

    /// Takes the next event of the run `kind` of `inst` into its records, `following` (from [`Self::following`])
    /// becoming the run's next; the run ends with its last. Returns the id of the event taken in.
    pub fn take_paged(&mut self, inst: &mut GraphInstance, kind: &str, following: Option<MatchedEvent>) -> Option<String> {
        let run = inst.paged_events.get_mut(kind)?;
        let taken = match following {
            Some(next) if run.count > 1 => {
                run.count -= 1;
                std::mem::replace(&mut run.next, next)
            }
            _ => inst.paged_events.remove(kind)?.next,
        };
        let id = taken.event_id.clone();
        if let Some(kept) = self.kept_event_ids.get_mut(&inst.instance_id) {
            kept.ids.insert(id.clone());
        }
        inst.matched_events.push(taken);
        Some(id)
    }

    /// The instance's own state changed (a selection, an outcome, an input, an escalation, a deadline): every
    /// candidate of it and its completion are stale.
    pub fn touch(&mut self, instance_id: &str) {
        if !self.dirty_all.contains(instance_id) {
            self.dirty_all.insert(instance_id.to_string());
        }
        if !self.completion_dirty.contains(instance_id) {
            self.completion_dirty.insert(instance_id.to_string());
        }
    }

    /// Puts the committed events, in their order, to the instances: through the index, or to every instance (the
    /// full scan). Either way an instance is left as [`deliver`] says. Returns how many times an event was put to an
    /// instance.
    pub fn route(&mut self, pack: &ContentPack, instances: &mut SharedMap<String, GraphInstance>, events: &[Event], indexed: bool) -> usize {
        let EventIndex { subs, by_type, by_type_entity, known, type_seen_by, kept_event_ids, dirty_all, dirty_nodes, completion_dirty, .. } = self;
        let mut checks = 0usize;
        let mut put = |inst: &mut GraphInstance, ev: &Event| {
            let (Some(gsubs), Some(graph), Some(kept)) = (subs.get(&inst.graph_id), pack.graphs.get(&inst.graph_id), kept_event_ids.get_mut(&inst.instance_id)) else {
                return;
            };
            let iid = inst.instance_id.clone();
            deliver(inst, graph, gsubs, ev, kept, |target| match target {
                LeafTarget::Node(nid) => {
                    if !dirty_all.contains(&iid) {
                        match dirty_nodes.get_mut(&iid) {
                            Some(nodes) => {
                                if !nodes.contains(nid) {
                                    nodes.insert(nid.clone());
                                }
                            }
                            None => {
                                dirty_nodes.insert(iid.clone(), BTreeSet::from([nid.clone()]));
                            }
                        }
                    }
                }
                LeafTarget::AllNodes => {
                    if !dirty_all.contains(&iid) {
                        dirty_all.insert(iid.clone());
                    }
                }
                LeafTarget::Completion => {
                    if !completion_dirty.contains(&iid) {
                        completion_dirty.insert(iid.clone());
                    }
                }
                LeafTarget::StateOnly => {}
            });
        };

        if !indexed {
            for inst in instances.values_mut() {
                let live = !inst.status.is_terminal();
                for ev in events {
                    if !inst.seen_event_types.contains(&ev.event_type) {
                        inst.seen_event_types.insert(ev.event_type.clone());
                    }
                    if live {
                        checks += 1;
                        put(inst, ev);
                    }
                }
            }
            return checks;
        }

        for ev in events {
            // The type, to every instance that has not seen it yet: those the index was told of since the type
            // last occurred.
            let told = type_seen_by.get(&ev.event_type).copied().unwrap_or(0);
            if told < known.len() {
                for iid in &known[told..] {
                    if let Some(inst) = instances.get_mut(iid) {
                        if !inst.seen_event_types.contains(&ev.event_type) {
                            inst.seen_event_types.insert(ev.event_type.clone());
                        }
                    }
                }
                type_seen_by.insert(ev.event_type.clone(), known.len());
            }
            // The event, to the instances it can reach.
            let everywhere = by_type.get(&ev.event_type);
            let mut reached: Vec<&String> = everywhere.map(|set| set.iter().collect()).unwrap_or_default();
            if let Some(by_entity) = by_type_entity.get(&ev.event_type) {
                let before = reached.len();
                let payload_entities = MENTION_PAYLOAD_KEYS.iter().filter_map(|k| ev.payload.get(k).and_then(Value::as_str));
                for entity in ev.actor_id.as_deref().into_iter().chain(ev.subject_ids.iter().map(String::as_str)).chain(payload_entities) {
                    if let Some(set) = by_entity.get(entity) {
                        reached.extend(set.iter().filter(|iid| !everywhere.map_or(false, |all| all.contains(*iid))));
                    }
                }
                if reached.len() > before + 1 {
                    reached[before..].sort();
                    reached.dedup();
                }
            }
            for iid in reached {
                if let Some(inst) = instances.get_mut(iid) {
                    checks += 1;
                    put(inst, ev);
                }
            }
        }
        checks
    }

    /// What the next round evaluates, in instance order, and takes it off the stale record: with the index, the
    /// stale candidates and the volatile nodes of the running instances; without, every node of every running
    /// instance. An instance that is not running keeps its marks until it is: a suspension and a resumption change
    /// nothing a candidate depends on, and what arrives in between is waiting when the instance runs again.
    pub fn take_plan(&mut self, instances: &SharedMap<String, GraphInstance>, indexed: bool) -> RoundPlan {
        let mut plan = Vec::new();
        if !indexed {
            for (iid, inst) in instances {
                if inst.status == InstanceStatus::Running {
                    self.dirty_all.remove(iid);
                    self.dirty_nodes.remove(iid);
                    plan.push((iid.clone(), None));
                }
            }
            return plan;
        }
        let ids: BTreeSet<String> = self.dirty_all.iter().chain(self.dirty_nodes.keys()).chain(self.volatile_instances.iter()).cloned().collect();
        for iid in ids {
            let Some(inst) = instances.get(&iid) else {
                continue;
            };
            if inst.status != InstanceStatus::Running {
                continue;
            }
            if self.dirty_all.remove(&iid) {
                self.dirty_nodes.remove(&iid);
                plan.push((iid, None));
                continue;
            }
            let mut nodes = self.dirty_nodes.remove(&iid).unwrap_or_default();
            if let Some(subs) = self.subs.get(&inst.graph_id) {
                nodes.extend(subs.volatile_nodes.iter().cloned());
            }
            if !nodes.is_empty() {
                plan.push((iid, Some(nodes.into_iter().collect())));
            }
        }
        plan
    }

    /// The running instances whose completion is looked at this epoch, in instance order, taken off the record.
    pub fn take_completions(&mut self, instances: &SharedMap<String, GraphInstance>, indexed: bool) -> Vec<String> {
        let running = |iid: &String| instances.get(iid).map_or(false, |i| i.status == InstanceStatus::Running);
        let ids: Vec<String> = if indexed {
            let ids: BTreeSet<&String> = self.completion_dirty.iter().chain(self.volatile_completions.iter()).collect();
            ids.into_iter().filter(|iid| running(iid)).cloned().collect()
        } else {
            instances.keys().filter(|iid| running(iid)).cloned().collect()
        };
        for iid in &ids {
            self.completion_dirty.remove(iid);
        }
        ids
    }

    /// The scheduler evaluated the node and did not make it a candidate: why.
    pub fn set_reason(&mut self, instance_id: &str, node_id: &str, reason: String) {
        match self.reasons.get_mut(instance_id) {
            Some(nodes) => match nodes.get_mut(node_id) {
                Some(old) => {
                    if *old != reason {
                        *old = reason;
                    }
                }
                None => {
                    nodes.insert(node_id.to_string(), reason);
                }
            },
            None => {
                self.reasons.insert(instance_id.to_string(), BTreeMap::from([(node_id.to_string(), reason)]));
            }
        }
    }

    /// The node is a candidate, or was selected: it has no reason for being left.
    pub fn clear_reason(&mut self, instance_id: &str, node_id: &str) {
        if let Some(nodes) = self.reasons.get_mut(instance_id) {
            nodes.remove(node_id);
        }
    }

    /// The node passed every check of its own and was left unselected for `reason`, which another instance's
    /// outcome or a later budget can lift: it is evaluated again in the next round, whatever else changes.
    pub fn leave_eligible(&mut self, instance_id: &str, node_id: &str, reason: &str) {
        self.set_reason(instance_id, node_id, reason.to_string());
        match self.dirty_nodes.get_mut(instance_id) {
            Some(nodes) => {
                nodes.insert(node_id.to_string());
            }
            None => {
                self.dirty_nodes.insert(instance_id.to_string(), BTreeSet::from([node_id.to_string()]));
            }
        }
    }

    /// Why each node of each running instance was left unselected when the scheduler last evaluated it, in instance
    /// and node order.
    pub fn unselected<'a>(&'a self, instances: &'a SharedMap<String, GraphInstance>) -> impl Iterator<Item = (&'a String, &'a String, &'a String)> + 'a {
        self.reasons
            .iter()
            .filter(|(iid, _)| instances.get(*iid).map_or(false, |i| i.status == InstanceStatus::Running))
            .flat_map(|(iid, nodes)| nodes.iter().map(move |(nid, reason)| (iid, nid, reason)))
    }
}
