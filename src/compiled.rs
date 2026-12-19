//! The content compiled when it is loaded (spec 5.2 "definitions/ ... compiler"; 9.3: "Index predicates by
//! dependencies").
//!
//! A content pack declares everything a story can be: its graphs, their nodes, roles, edges, constraints and
//! conditions. [`Compiled::new`] turns that, once, into what the scheduler runs on:
//!
//! - every declared name is a label ([`nexus::Label`]), the same number in every engine that shares the space;
//! - a graph is a row, its nodes are rows in the order of their ids, and what refers to one holds its number;
//! - every condition is a [`Program`]: instructions over an instance's row;
//! - what each node's candidate depends on is worked out here: the world events that can reach it (by type and by
//!   whom they are about), whether it reads the world or the clock, which edges gate it and which constraints apply
//!   to it.
//!
//! The declarations themselves ([`crate::schema`]) stay as they were written: they are what a host or a tool reads,
//! what the content hash is over, and what the procedures that have not been moved onto rows still read.

use crate::logic::{CondExpr, EventScope};
use crate::names::{LabelMap, LabelSet, Names};
use crate::program::{named_cell, Op, Program};
use crate::schema::{
    BindingCorrelation, BindingScope, ConstraintPhase, ConstraintScope, ConstraintSeverity, ContentPack, ControlPolicy, EdgeKind, EdgeScope, GraphDef, NarrativeEffect, RepeatScope,
    ResolutionScope, RoleMode, ScriptedAlternate,
};
use crate::table::{MatchedRow, Signature};
use nexus::{Cell, KeyMap, Label, Text, Tick, Value};
use std::sync::Arc;

/// The payload fields that name an entity an event is about, beside its actor and its subjects.
pub(crate) use crate::logic::MENTION_PAYLOAD_KEYS;

/// The context a condition on a world event asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LeafScope {
    Global,
    Instance,
    Role(Label),
}

/// What an event that reaches a condition makes stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LeafTarget {
    /// The candidate of one node, by its row: the condition is in its eligibility or in a constraint on it.
    Node(u16),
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
    /// The leaf reads the events kept as records (`event_matched`).
    pub keeps_record: bool,
    /// For a consuming `event_matched`, the payload it asks for: an event with that payload is kept as its own
    /// record. `None` for a leaf that consumes nothing.
    pub consume_filter: Option<Vec<(Label, Cell)>>,
    pub target: LeafTarget,
}

/// What a graph's conditions depend on (the watcher keys of its instances): the world events, by type, and the
/// nodes whose candidates depend on what the domain is not told has changed.
#[derive(Clone, Debug, Default)]
pub(crate) struct Subs {
    pub leaves: KeyMap<Label, Vec<EventLeaf>>,
    /// The event types with leaves, in the order of their labels.
    pub leaf_types: Vec<Label>,
    /// The rows of the nodes whose candidate depends on the world, the clock or a choice, in row order (spec 9.3:
    /// "Perform a full invalidation when a provider cannot supply reliable dependency information").
    pub volatile_nodes: Vec<u16>,
    /// Non-replaceable fixed/context roles needing only entity type and availability.
    pub pinned: Vec<(Label, u16)>,
    /// `(source role, target role, dimension)` of each relationship condition between roles with one possible entity
    /// each, and what it decides.
    pub relations: Vec<(Label, Label, Label, LeafTarget)>,
    pub completion_volatile: bool,
    pub boundaries: Vec<(Tick, LeafTarget)>,
    pub windows: KeyMap<Label, Vec<(Tick, LeafTarget)>>,
    /// Event type -> the payload fields an `event_matched` condition on it reads, in the order of their labels: with
    /// the fields that name whom an event is about, what tells two events of the type apart.
    pub payload_keys: KeyMap<Label, Vec<Label>>,
}

/// Whether the role can only ever be the one entity its instance starts with.
fn one_entity(r: &crate::schema::RoleDef) -> bool {
    !r.replacement_allowed && matches!(r.mode, RoleMode::Fixed(_) | RoleMode::Context(_))
}

impl Subs {
    fn leaf(&mut self, event_type: Label, leaf: EventLeaf) {
        self.leaves.entry(event_type).or_default().push(leaf);
    }

    fn boundary(&mut self, when: Option<Tick>, target: LeafTarget) {
        if let Some(tick) = when {
            if target != LeafTarget::StateOnly {
                self.boundaries.push((tick, target));
            }
        }
    }

    /// Records what wakes a condition for `target`. Returns whether it also reads something of the world that nothing
    /// recorded here tells of.
    fn scan(&mut self, g: &GraphDef, c: &CondExpr, target: LeafTarget, names: &mut Names) -> bool {
        match c {
            CondExpr::All(args) | CondExpr::Any(args) => args.iter().fold(false, |volatile, a| self.scan(g, a, target, names) || volatile),
            CondExpr::Not(inner) => self.scan(g, inner, target, names),
            CondExpr::EventOccurred { event_type } => {
                self.leaf(names.intern(event_type), EventLeaf { scope: LeafScope::Global, keeps_record: false, consume_filter: None, target });
                false
            }
            CondExpr::EventWithin { event_type, ticks } => {
                let kind = names.intern(event_type);
                self.leaf(kind, EventLeaf { scope: LeafScope::Global, keeps_record: false, consume_filter: None, target });
                if target != LeafTarget::StateOnly {
                    self.windows.entry(kind).or_default().push((*ticks, target));
                }
                false
            }
            CondExpr::EventMatched { event_type, scope, role_id, payload_equals, consume } => {
                let scope = match scope {
                    EventScope::Global => LeafScope::Global,
                    EventScope::Instance => LeafScope::Instance,
                    EventScope::Role => LeafScope::Role(names.intern(role_id.as_deref().unwrap_or_default())),
                };
                let event = names.intern(event_type);
                let keys = self.payload_keys.entry(event).or_default();
                for key in payload_equals.keys() {
                    let key = names.intern(key);
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                let consume_filter = consume.as_ref().map(|_| payload_equals.iter().map(|(k, v)| (names.intern(k), named_cell(v, names))).collect());
                self.leaf(event, EventLeaf { scope, keeps_record: true, consume_filter, target });
                false
            }
            CondExpr::EntityAvailable { .. }
            | CondExpr::EntityAttrEquals { .. }
            | CondExpr::ObserverKnows { .. }
            | CondExpr::WorldFactEquals { .. } => true,
            CondExpr::RelationshipAtLeast { source_role, target_role, dimension, .. } => {
                let known = |id: &str| g.roles.get(id).is_some_and(one_entity);
                if !known(source_role) || !known(target_role) || target == LeafTarget::Completion {
                    return true;
                }
                if target != LeafTarget::StateOnly {
                    self.relations.push((names.intern(source_role), names.intern(target_role), names.intern(dimension), target));
                }
                false
            }
            CondExpr::TickAtLeast(when) => {
                self.boundary(Some(*when), target);
                false
            }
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

    fn from_graph(g: &GraphDef, node_row: &KeyMap<Label, u16>, names: &mut Names) -> Subs {
        let mut s = Subs::default();
        let mut volatile_nodes: Vec<u16> = Vec::new();
        let row = |names: &mut Names, id: &str| node_row.get(&names.intern(id)).copied();
        let all_rows: Vec<u16> = (0..g.nodes.len() as u16).collect();
        for (at, (_, n)) in g.nodes.iter().enumerate() {
            let at = at as u16;
            let mut volatile = s.scan(g, &n.eligibility, LeafTarget::Node(at), names);
            for role_id in &n.roles {
                if let Some(r) = g.roles.get(role_id) {
                    if one_entity(r) && r.required_fact.is_none() {
                        s.pinned.push((names.intern(role_id), at));
                    } else {
                        volatile = true;
                    }
                }
            }
            if let Some(invalidation) = &n.invalidation {
                s.scan(g, &invalidation.when, LeafTarget::StateOnly, names);
            }
            // A deadline that counts from an event reads the tick the event was last committed at.
            if let Some(event_type) = &n.timeout_after_event {
                s.leaf(names.intern(event_type), EventLeaf { scope: LeafScope::Global, keeps_record: false, consume_filter: None, target: LeafTarget::StateOnly });
            }
            for o in &n.outcomes {
                s.scan(g, &o.when, LeafTarget::StateOnly, names);
            }
            if volatile {
                volatile_nodes.push(at);
            }
        }
        // A dependency edge that reads the other instances of the graph is not told when they change: its target is
        // read in every round, as a node that depends on the world is.
        for e in g.edges.iter().filter(|e| e.instance_scope == EdgeScope::Graph && !e.kind.is_effect()) {
            volatile_nodes.extend(row(names, &e.target_node));
        }
        for (at, (_, n)) in g.nodes.iter().enumerate() {
            if g.effective_policy(n) == ControlPolicy::Scripted {
                volatile_nodes.push(at as u16);
            }
        }
        for c in &g.constraints {
            if c.evaluation_phase == ConstraintPhase::Completion {
                s.boundary(c.expires_at_tick, LeafTarget::Completion);
                s.completion_volatile |= s.scan(g, &c.condition, LeafTarget::Completion, names);
            }
            let on_target = |s: &mut Subs, names: &mut Names, volatile_nodes: &mut Vec<u16>| match &c.target_node {
                Some(target) => {
                    // A constraint on a node the graph has not: its leaves reach nothing the scheduler evaluates.
                    let target_row = row(names, target);
                    let leaf_target = target_row.map_or(LeafTarget::StateOnly, LeafTarget::Node);
                    s.boundary(c.expires_at_tick, leaf_target);
                    if s.scan(g, &c.condition, leaf_target, names) {
                        volatile_nodes.extend(target_row);
                    }
                }
                None => {
                    s.boundary(c.expires_at_tick, LeafTarget::AllNodes);
                    if s.scan(g, &c.condition, LeafTarget::AllNodes, names) {
                        volatile_nodes.extend(all_rows.iter().copied());
                    }
                }
            };
            match c.scope {
                ConstraintScope::Node | ConstraintScope::Instance | ConstraintScope::Domain => on_target(&mut s, names, &mut volatile_nodes),
                ConstraintScope::Arc => {
                    let targets: Vec<u16> = g.nodes.values().enumerate().filter(|(_, n)| c.target_arc.as_deref().map_or(true, |a| n.arc_id == a)).map(|(at, _)| at as u16).collect();
                    s.boundary(c.expires_at_tick, LeafTarget::AllNodes);
                    if s.scan(g, &c.condition, LeafTarget::AllNodes, names) {
                        volatile_nodes.extend(targets);
                    }
                }
            }
        }
        // A group that counts the outcomes of every instance of the graph, or has an evaluation deadline, is read in
        // every round.
        let shared_groups = g.outcome_groups.iter().any(|grp| grp.resolution_scope == ResolutionScope::Graph || grp.deadline_ticks.is_some());
        s.completion_volatile |= s.scan(g, &g.completion_condition, LeafTarget::Completion, names) || shared_groups;
        s.boundaries.sort_unstable();
        s.boundaries.dedup();
        for targets in s.windows.values_mut() {
            targets.sort_unstable();
            targets.dedup();
        }
        volatile_nodes.sort_unstable();
        volatile_nodes.dedup();
        s.pinned.retain(|(_, at)| volatile_nodes.binary_search(at).is_err());
        s.relations.retain(|r| !matches!(r.3, LeafTarget::Node(at) if volatile_nodes.binary_search(&at).is_ok()));
        s.relations.sort_unstable();
        s.relations.dedup();
        s.volatile_nodes = volatile_nodes;
        s.finish();
        s
    }

    fn finish(&mut self) {
        self.leaf_types = self.leaves.keys().copied().collect();
        self.leaf_types.sort_unstable();
        for keys in self.payload_keys.values_mut() {
            keys.sort_unstable();
        }
    }

    pub fn has_volatile_node(&self) -> bool {
        !self.volatile_nodes.is_empty()
    }

    /// The signature of an event from its header and the cells of its payload fields: `field` gives the cell of a
    /// field, when the event has it.
    pub fn signature<'a>(&self, event_type: Label, actor: Label, subjects: &[Label], mention: &[Label; 4], field: impl Fn(Label) -> Option<&'a Cell>) -> Signature {
        let read = self.payload_keys.get(&event_type).map_or(&[][..], |keys| keys);
        let mut fields: Vec<(Label, Cell)> = Vec::new();
        for key in mention.iter().chain(read) {
            if let Some(cell) = field(*key) {
                if !fields.iter().any(|(k, _)| k == key) {
                    fields.push((*key, cell.clone()));
                }
            }
        }
        fields.sort_by_key(|(key, _)| *key);
        Signature { event_type, actor, subjects: subjects.to_vec(), fields }
    }

    pub fn signature_of_row(&self, ev: &MatchedRow, mention: &[Label; 4]) -> Signature {
        self.signature(ev.event_type, ev.actor, &ev.subjects, mention, |key| ev.fields.get(key))
    }
}

#[derive(Clone, Debug)]
pub(crate) enum CRoleMode {
    Fixed(Label),
    /// The key of the instance's context that names the entity.
    Context(Label),
    Dynamic,
    Inherited { from_node: Label, role: Label },
    Collective,
}

#[derive(Clone, Debug)]
pub(crate) struct CRole {
    pub label: Label,
    pub entity_type: Arc<str>,
    pub mode: CRoleMode,
    pub min_cardinality: usize,
    pub max_cardinality: usize,
    pub binding_scope: BindingScope,
    /// The roles this one must be distinct from, or that must be distinct from it (spec 11.1 step 5), with each
    /// one's binding scope.
    pub distinct: Vec<(Label, BindingScope)>,
    pub require_available: bool,
    pub required_fact: Option<Arc<str>>,
    pub replacement_allowed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CCorrelation {
    Any,
    Latest,
    SameBindingKey,
    Occurrence(u32),
}

#[derive(Clone, Debug)]
pub(crate) struct CEdge {
    pub label: Label,
    pub source: Label,
    pub target: Label,
    /// [`Label::NONE`] when the edge names no outcome.
    pub source_outcome: Label,
    pub kind: EdgeKind,
    pub scope: EdgeScope,
    pub correlation: CCorrelation,
    /// The roles a `same_binding_key` correlation compares.
    pub key_roles: Vec<Label>,
    /// The activation gate an `enables` edge opens: its token, or its target.
    pub gate: Label,
}

#[derive(Clone, Debug)]
pub(crate) struct CConstraint {
    pub label: Label,
    pub scope: ConstraintScope,
    pub phase: ConstraintPhase,
    pub severity: ConstraintSeverity,
    pub hard: bool,
    pub soft_penalty: i64,
    pub reason_code: Text,
    pub expires_at_tick: Option<Tick>,
    pub target_node: Option<Label>,
    pub target_arc: Option<Label>,
    pub condition: Program,
}

impl CConstraint {
    pub fn is_active_at(&self, tick: Tick) -> bool {
        self.expires_at_tick.map_or(true, |exp| tick < exp)
    }

    /// As [`crate::schema::ConstraintDef::applies_to`], for a node and its arc.
    pub fn applies_to(&self, node: Option<Label>, arc: Option<Label>) -> bool {
        match self.scope {
            ConstraintScope::Node | ConstraintScope::Instance | ConstraintScope::Domain => match (self.target_node, node) {
                (Some(t), Some(n)) => t == n,
                (None, _) => true,
                (Some(_), None) => false,
            },
            ConstraintScope::Arc => match (self.target_arc, arc) {
                (Some(t), Some(a)) => t == a,
                (None, _) => true,
                (Some(_), None) => false,
            },
        }
    }
}

/// A node's invalidation rule (spec 8, 12).
#[derive(Clone, Debug)]
pub(crate) struct CInvalidation {
    pub when: Program,
    pub states: Vec<crate::state::OccurrenceStatus>,
}

/// A declared condition that disposes of an open obligation (spec 17).
#[derive(Clone, Debug)]
pub(crate) struct CResolution {
    pub when: Program,
    pub disposition: Text,
    pub status: crate::state::ObligationStatus,
}

#[derive(Clone, Debug)]
pub(crate) enum CRepeatScope {
    Instance,
    Binding(Vec<Label>),
}

#[derive(Clone, Debug)]
pub(crate) struct CNode {
    pub label: Label,
    pub arc: Label,
    /// The node's roles, in the order it declares them.
    pub roles: Vec<Label>,
    pub eligibility: Program,
    /// Outcome programs and static dependency lists in declaration order.
    pub outcomes: Vec<Program>,
    pub outcome_world: bool,
    pub outcome_constraints: Vec<u16>,
    pub effects: Vec<u16>,
    pub opens: Vec<Label>,
    pub repeat_scope: CRepeatScope,
    pub max_count: u32,
    pub cooldown_ticks: Tick,
    pub count_on_select: bool,
    /// The `requires`, `enables` and `excludes` edges into the node, and the `excludes` edges it is an end of: each
    /// a position in the graph's edges, in the order they are declared.
    pub requires: Vec<u16>,
    pub enables: Vec<u16>,
    pub excluded_by: Vec<u16>,
    pub exclusion_edges: Vec<u16>,
    pub exclusion_keys: Vec<Label>,
    /// The constraints a candidate of the node is held to (every phase but outcome and completion), as positions in
    /// the graph's constraints.
    pub constraints: Vec<u16>,
    pub priority: i64,
    pub cost: i64,
    /// A scripted node that takes its authored alternate outcome when its prerequisite is not satisfied (spec 13).
    pub scripted_alternate: bool,
    /// The obligation definitions the node can dispose of: by an effect of its start or an outcome, or a `resolves`
    /// edge from it (spec 15.1 `obligation_adjustment`).
    pub disposes: LabelSet,
    pub invalidation: Option<CInvalidation>,
    /// A deadline that counts from an event (spec 12.2): the event type and the ticks after it.
    pub timeout_after_event: Option<(Label, Tick)>,
}

#[derive(Clone, Debug)]
pub(crate) struct CGraph {
    pub label: Label,
    /// The nodes in the order of their ids: a node's row is its position.
    pub nodes: Vec<CNode>,
    node_rows: KeyMap<Label, u16>,
    pub roles: LabelMap<CRole>,
    pub edges: Vec<CEdge>,
    pub constraints: Vec<CConstraint>,
    pub completion: Program,
    pub triggers: KeyMap<Label, (usize, Option<Program>)>,
    pub by_gate: KeyMap<Label, Vec<Label>>,
    /// The hard completion-phase constraints on the whole graph, as positions in its constraints.
    pub completion_constraints: Vec<u16>,
    /// The graph declares outcome groups (spec 7.1): its completion counts outcomes as well.
    pub has_groups: bool,
    /// Obligation definition -> the conditions that dispose of an open obligation of it, in declared order.
    pub resolutions: LabelMap<Vec<CResolution>>,
    /// Obligation definition -> its escalation steps: each one's id and the ticks after the obligation opens.
    pub escalations: LabelMap<Vec<(Label, Tick)>>,
    /// An occurrence or an open obligation of the graph can be waiting on a condition that reads the world or the
    /// clock: its instances are looked at in every epoch while they have one.
    pub watches_outside: bool,
    pub allow_partial_binding_search: bool,
    pub subs: Subs,
}

impl CGraph {
    pub fn node_row(&self, node: Label) -> Option<u16> {
        self.node_rows.get(&node).copied()
    }

    pub fn node(&self, node: Label) -> Option<&CNode> {
        self.node_row(node).map(|row| &self.nodes[row as usize])
    }

    fn new(g: &GraphDef, names: &mut Names) -> CGraph {
        let label = names.intern(&g.id);
        let node_rows: KeyMap<Label, u16> = g.nodes.keys().enumerate().map(|(at, id)| (names.intern(id), at as u16)).collect();
        let roles: LabelMap<CRole> = g
            .roles
            .iter()
            .map(|(id, r)| {
                let distinct = g
                    .roles
                    .values()
                    .filter(|other| other.id != *id && (r.distinct_from.contains(&other.id) || other.distinct_from.contains(id)))
                    .map(|other| (names.intern(&other.id), other.binding_scope))
                    .collect();
                let mode = match &r.mode {
                    RoleMode::Fixed(entity) => CRoleMode::Fixed(names.intern(entity)),
                    RoleMode::Context(key) => CRoleMode::Context(names.intern(key)),
                    RoleMode::Dynamic => CRoleMode::Dynamic,
                    RoleMode::Inherited { from_node, role_id } => CRoleMode::Inherited { from_node: names.intern(from_node), role: names.intern(role_id) },
                    RoleMode::Collective => CRoleMode::Collective,
                };
                let role = CRole {
                    label: names.intern(id),
                    entity_type: Arc::from(r.entity_type.as_str()),
                    mode,
                    min_cardinality: r.min_cardinality,
                    max_cardinality: r.max_cardinality,
                    binding_scope: r.binding_scope,
                    distinct,
                    require_available: r.require_available,
                    required_fact: r.required_fact.as_deref().map(Arc::from),
                    replacement_allowed: r.replacement_allowed,
                };
                (role.label, role)
            })
            .collect();
        let edges: Vec<CEdge> = g
            .edges
            .iter()
            .map(|e| CEdge {
                label: names.intern(&e.id),
                source: names.intern(&e.source_node),
                target: names.intern(&e.target_node),
                source_outcome: e.source_outcome.as_deref().map_or(Label::NONE, |o| names.intern(o)),
                kind: e.kind,
                scope: e.instance_scope,
                correlation: match e.effective_correlation() {
                    BindingCorrelation::Any => CCorrelation::Any,
                    BindingCorrelation::Latest => CCorrelation::Latest,
                    BindingCorrelation::SameBindingKey { .. } => CCorrelation::SameBindingKey,
                    BindingCorrelation::Occurrence { ordinal } => CCorrelation::Occurrence(*ordinal),
                },
                key_roles: e.key_roles(g).iter().map(|r| names.intern(r)).collect(),
                gate: names.intern(e.token_or_target()),
            })
            .collect();
        let constraints: Vec<CConstraint> = g
            .constraints
            .iter()
            .map(|c| CConstraint {
                label: names.intern(&c.id),
                scope: c.scope,
                phase: c.evaluation_phase,
                severity: c.severity,
                hard: c.hard,
                soft_penalty: c.soft_penalty,
                reason_code: c.reason_code.as_str().into(),
                expires_at_tick: c.expires_at_tick,
                target_node: c.target_node.as_deref().map(|n| names.intern(n)),
                target_arc: c.target_arc.as_deref().map(|a| names.intern(a)),
                condition: Program::compile(&c.condition, names),
            })
            .collect();
        let nodes: Vec<CNode> = g
            .nodes
            .values()
            .map(|n| {
                let node = names.intern(&n.id);
                let arc = names.intern(&n.arc_id);
                let edges_where = |keep: &dyn Fn(&CEdge) -> bool| -> Vec<u16> { edges.iter().enumerate().filter(|(_, e)| keep(e)).map(|(at, _)| at as u16).collect() };
                let by_effect = n.start_effects.iter().chain(n.outcomes.iter().flat_map(|o| o.effects.iter())).filter_map(|e| match e {
                    NarrativeEffect::DisposeObligation { obligation_def_id, .. } => Some(obligation_def_id.as_str()),
                    _ => None,
                });
                let by_edge = g.edges.iter().filter(|e| e.kind == EdgeKind::Resolves && e.source_node == n.id).filter_map(|e| e.token.as_deref());
                let disposes: Vec<&str> = by_effect.chain(by_edge).collect();
                CNode {
                    label: node,
                    arc,
                    roles: n.roles.iter().map(|r| names.intern(r)).collect(),
                    eligibility: Program::compile(&n.eligibility, names),
                    outcomes: n.outcomes.iter().map(|o| Program::compile(&o.when, names)).collect(),
                    outcome_world: n.outcomes.iter().any(|o| crate::logic::reads_world(&o.when)),
                    outcome_constraints: constraints.iter().enumerate()
                        .filter(|(_, c)| c.phase == ConstraintPhase::Outcome && c.hard && c.applies_to(Some(node), Some(arc)))
                        .map(|(at, _)| at as u16).collect(),
                    effects: edges_where(&|e| e.source == node && e.kind.is_effect()),
                    opens: g.obligations.values().filter(|o| o.open_on == n.id).map(|o| names.intern(&o.id)).collect(),
                    repeat_scope: match &n.repeat.scope {
                        RepeatScope::Instance => CRepeatScope::Instance,
                        RepeatScope::Binding { roles } => CRepeatScope::Binding(roles.iter().map(|r| names.intern(r)).collect()),
                    },
                    max_count: n.repeat.max_count,
                    cooldown_ticks: n.repeat.cooldown_ticks,
                    count_on_select: n.repeat.count_on_select,
                    requires: edges_where(&|e| e.target == node && e.kind == EdgeKind::Requires),
                    enables: edges_where(&|e| e.target == node && e.kind == EdgeKind::Enables),
                    excluded_by: edges_where(&|e| e.target == node && e.kind == EdgeKind::Excludes),
                    exclusion_edges: edges_where(&|e| e.kind == EdgeKind::Excludes && (e.source == node || e.target == node)),
                    exclusion_keys: n.exclusion_keys.iter().map(|k| names.intern(k)).collect(),
                    constraints: constraints
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.phase != ConstraintPhase::Outcome && c.phase != ConstraintPhase::Completion && c.applies_to(Some(node), Some(arc)))
                        .map(|(at, _)| at as u16)
                        .collect(),
                    priority: n.priority,
                    cost: n.cost,
                    scripted_alternate: g.effective_policy(n) == ControlPolicy::Scripted && matches!(n.alternate_disposition, Some(ScriptedAlternate::Outcome { .. })),
                    disposes: disposes.into_iter().map(|d| names.intern(d)).collect(),
                    invalidation: n.invalidation.as_ref().map(|rule| CInvalidation { when: Program::compile(&rule.when, names), states: rule.states.clone() }),
                    timeout_after_event: n.timeout_ticks.zip(n.timeout_after_event.as_ref()).map(|(ticks, event)| (names.intern(event), ticks)),
                }
            })
            .collect();
        let mut by_gate: KeyMap<Label, Vec<Label>> = Default::default();
        for n in g.nodes.values() {
            if let CondExpr::GateActive { gate_id } = &n.eligibility {
                by_gate.entry(names.intern(gate_id)).or_default().push(names.intern(&n.id));
            }
        }
        let triggers = g.activation_triggers.iter().enumerate()
            .map(|(i,t)| (names.intern(&t.id), (i, t.condition.as_ref().map(|c| Program::compile(c, names))))).collect();
        let subs = Subs::from_graph(g, &node_rows, names);
        let completion_constraints = constraints.iter().enumerate().filter(|(_, c)| c.phase == ConstraintPhase::Completion && c.hard && c.applies_to(None, None)).map(|(at, _)| at as u16).collect();
        let resolutions: LabelMap<Vec<CResolution>> = g
            .obligation_resolution_conditions
            .iter()
            .map(|(def, conditions)| {
                let compiled = conditions.iter().map(|rc| CResolution { when: Program::compile(&rc.when, names), disposition: rc.disposition.as_str().into(), status: rc.status }).collect();
                (names.intern(def), compiled)
            })
            .collect();
        let escalations = g.obligations.iter().map(|(def, o)| (names.intern(def), o.escalation.iter().map(|step| (names.intern(&step.id), step.after_ticks)).collect())).collect();
        let watches_outside = nodes.iter().any(|n| n.invalidation.as_ref().map_or(false, |rule| rule.when.reads_outside())) || resolutions.values().flatten().any(|rc| rc.when.reads_outside());
        CGraph {
            label,
            nodes,
            node_rows,
            roles,
            edges,
            constraints,
            completion: Program::compile(&g.completion_condition, names),
            completion_constraints,
            triggers,
            by_gate,
            has_groups: !g.outcome_groups.is_empty(),
            resolutions,
            escalations,
            watches_outside,
            allow_partial_binding_search: g.allow_partial_binding_search,
            subs,
        }
    }
}

/// The content pack, compiled.
#[derive(Clone, Debug, Default)]
pub struct Compiled {
    /// The graphs in the order of their ids: a graph's row is its position.
    pub(crate) graphs: Vec<CGraph>,
    graph_rows: KeyMap<Label, u32>,
    /// The labels of [`MENTION_PAYLOAD_KEYS`].
    pub(crate) mention_keys: [Label; 4],
    /// The candidate-phase hard constraints declared on the whole narrative domain, as `(graph row, constraint)`, in
    /// the order of the graphs and of their declaration.
    pub(crate) domain_constraints: Vec<(u32, u16)>,
    /// Event type -> the payload fields any condition of the content compares, in the order of their labels: the
    /// fields a record of an event of the type holds as cells.
    read_keys: KeyMap<Label, Vec<Label>>,
    /// Event type -> the declared graph triggers on it, as `(priority, graph, trigger)`.
    pub(crate) triggers_by_type: KeyMap<Label, Vec<(i64, String, String)>>,
    /// The declared graph triggers on a world condition alone.
    pub(crate) condition_triggers: Vec<(i64, String, String)>,
    /// The event types something of the content waits for: a condition, a deadline or a trigger.
    pub(crate) watched_types: nexus::KeySet<Label>,
}

fn collect_read_keys(cond: &CondExpr, names: &mut Names, into: &mut KeyMap<Label, Vec<Label>>) {
    match cond {
        CondExpr::All(args) | CondExpr::Any(args) => args.iter().for_each(|a| collect_read_keys(a, names, into)),
        CondExpr::Not(inner) => collect_read_keys(inner, names, into),
        CondExpr::EventMatched { event_type, payload_equals, .. } => {
            let keys = into.entry(names.intern(event_type)).or_default();
            for key in payload_equals.keys() {
                let key = names.intern(key);
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        _ => {}
    }
}

impl Compiled {
    pub(crate) fn new(pack: &ContentPack, names: &mut Names) -> Compiled {
        let mention_keys = MENTION_PAYLOAD_KEYS.map(|key| names.intern(key));
        let mut graphs: Vec<CGraph> = pack.graphs.values().map(|g| CGraph::new(g, names)).collect();
        let has_domain_constraints = pack.graphs.values().any(|g| g.constraints.iter().any(|c| c.scope == ConstraintScope::Domain));
        let mut compiled = Compiled { mention_keys, ..Compiled::default() };
        for (at, (g, def)) in graphs.iter_mut().zip(pack.graphs.values()).enumerate() {
            if has_domain_constraints {
                g.subs.volatile_nodes = (0..g.nodes.len() as u16).collect();
                g.subs.completion_volatile = true;
            }
            compiled.graph_rows.insert(g.label, at as u32);
            for (c_at, c) in g.constraints.iter().enumerate() {
                if c.scope == ConstraintScope::Domain && c.phase == ConstraintPhase::Candidate && c.hard {
                    compiled.domain_constraints.push((at as u32, c_at as u16));
                }
            }
            compiled.watched_types.extend(g.subs.leaf_types.iter().copied());
            // Every condition of the graph, wherever it is declared: what a record of an event must hold as cells.
            let mut conditions: Vec<&CondExpr> = vec![&def.completion_condition];
            for n in def.nodes.values() {
                conditions.push(&n.eligibility);
                conditions.extend(n.invalidation.as_ref().map(|i| &i.when));
                conditions.extend(n.outcomes.iter().map(|o| &o.when));
            }
            conditions.extend(def.constraints.iter().map(|c| &c.condition));
            conditions.extend(def.activation_triggers.iter().filter_map(|t| t.condition.as_ref()));
            conditions.extend(def.obligation_resolution_conditions.values().flatten().map(|rc| &rc.when));
            for cond in conditions {
                collect_read_keys(cond, names, &mut compiled.read_keys);
            }
            for t in &def.activation_triggers {
                let entry = (t.priority, def.id.clone(), t.id.clone());
                match &t.event_type {
                    Some(event_type) => {
                        let event = names.intern(event_type);
                        compiled.watched_types.insert(event);
                        compiled.triggers_by_type.entry(event).or_default().push(entry);
                    }
                    None => compiled.condition_triggers.push(entry),
                }
            }
        }
        for keys in compiled.read_keys.values_mut() {
            keys.sort_unstable();
        }
        compiled.graphs = graphs;
        compiled
    }

    /// The row of the graph `label`; [`crate::table::NO_GRAPH`] when the content has none.
    pub(crate) fn graph_row(&self, label: Label) -> u32 {
        self.graph_rows.get(&label).copied().unwrap_or(crate::table::NO_GRAPH)
    }

    pub(crate) fn graph(&self, row: u32) -> Option<&CGraph> {
        self.graphs.get(row as usize)
    }

    /// The payload fields of an event of `event_type` that a record holds as cells: those that name whom the event
    /// is about, and those a condition compares.
    pub(crate) fn record_keys(&self, event_type: Label) -> impl Iterator<Item = Label> + '_ {
        let read = self.read_keys.get(&event_type).map_or(&[][..], |keys| keys);
        self.mention_keys.iter().copied().chain(read.iter().copied().filter(|key| !self.mention_keys.contains(key)))
    }

    /// The cells a record of an event of `event_type` with `payload` holds ([`Self::record_keys`]).
    pub(crate) fn record_fields(&self, event_type: Label, payload: &Value, names: &mut Names) -> LabelMap<Cell> {
        let Value::Map(map) = payload else { return LabelMap::new() };
        let keys: Vec<Label> = self.record_keys(event_type).collect();
        keys.into_iter().filter_map(|key| map.get(names.name(key)).cloned().map(|value| (key, named_cell(&value, names)))).collect()
    }
}

/// Whether a program asks anything of the world or the clock.
#[allow(dead_code)]
pub(crate) fn reads_world_or_clock(program: &Program) -> bool {
    program.ops.iter().any(|op| matches!(op, Op::Available { .. } | Op::Attr { .. } | Op::Relationship { .. } | Op::Knows { .. } | Op::Fact { .. } | Op::TickAtLeast(_) | Op::EventWithin { .. }))
}
