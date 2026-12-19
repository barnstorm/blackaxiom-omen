//! Routing of committed world events to the graph instances they can matter to, and the record of which
//! candidates are stale (spec 9.3: "Index predicates by dependencies. On a committed event, mark affected
//! expressions dirty."; spec 28; AT-06).
//!
//! Everything here is derived from the compiled content and the instances' rows: nothing is state, nothing is in a
//! checkpoint or a state hash (spec 6: "Exclude caches ... from semantic state hashes"), and a restored domain
//! builds it again (spec 27.3 step 4: "Rebuild derived indexes").
//!
//! A world event arrives as text (the provider contract) and is read once, at this edge, into labels and cells
//! ([`arrive`], through NEXUS's typed form). From there on everything is numbers: the watcher table is keyed by the
//! event type's label, or by the type and the entity the event is about; what it finds are row numbers; an
//! instance's row is written with labels and cells.
//!
//! One rule says what an event leaves in an instance ([`deliver`]). Two paths apply it: the index finds the
//! instances an event can reach and puts it to those; the full scan puts every event to every instance. The domain
//! takes one or the other by `DomainConfig::indexed_routing`, and `tests/routing_perf.rs` holds them to the same
//! selections and the same state hash.
//!
//! What an event leaves in an instance:
//!
//! - its type in the row's seen types, for every instance, whatever its conditions name;
//! - the tick in the row's last ticks, when a condition of the instance's graph names the type without a context
//!   (`event_occurred`, `event_within`, a global `event_matched`);
//! - a record, when an `event_matched` condition of the graph could ever be satisfied by it: the type is the
//!   condition's, and for a condition in a context the event is about that context. An instance's context does not
//!   change, so an event about anything else can never satisfy an instance-scoped condition. A role's entity can
//!   change (a dynamic role is bound later, a host gives a role to someone else), so a role-scoped condition keeps
//!   every event of its type, unless nothing can rebind the role (a fixed or context role that forbids
//!   replacement), when only events about its one entity are kept.
//!
//!   An instance keeps one record of each kind of event its conditions can tell apart ([`Signature`]): the same
//!   type, actor and subjects, and the same values of the payload fields an `event_matched` condition of the graph
//!   on the type reads, and of the fields that name the entity an event is about. A condition that does not consume
//!   reads only whether a matching event exists, so one record of each kind answers it as every one would. An event
//!   a consuming condition (`consume`) could take authorizes a selection of its own (spec 9.3, AT-07): it is pending
//!   work until it is consumed. Of a kind the instance keeps a record of already, such events are not kept one by
//!   one: the instance keeps the earliest in full and counts the rest, which stay in the world's journal up to the
//!   latest one's sequence ([`PagedRow`]). When a selection takes the earliest, the next is read back from the
//!   world's journal ([`EventIndex::following`]). Every one is taken once, in the world's order, as if each had been
//!   kept (spec 28: "Bound memory use with paged journal storage and indexes").
//!
//! An instance that has ended keeps what it has and takes no tick and no record.

use crate::compiled::{CGraph, CRoleMode, Compiled, EventLeaf, LeafScope, LeafTarget};
use crate::names::Names;
use crate::provider::WorldView;
use crate::state::InstanceStatus;
use crate::table::{InstanceRow, InstanceTable, MatchedRow, PagedRow};
use nexus::{Cell, Change, ErrorCode, Event, KeyMap, Label, NexusError, Result, Schemas, TypedEvent, Value, CHANGES_KEY};
use std::sync::Arc;

/// A committed world event as the domain reads it: its header as labels, the payload fields a condition can read as
/// cells, and the fields its sender says it wrote. The text it arrived as is kept for the record of it.
pub(crate) struct Arrived<'a> {
    pub text: &'a Event,
    pub event_type: Label,
    /// Something of the content waits for events of this type. The rest is filled only then.
    pub watched: bool,
    pub actor: Label,
    pub subjects: Vec<Label>,
    pub fields: crate::names::LabelMap<Cell>,
    /// What the event's sender wrote (NEXUS hook contract): kept for the watchers of world state.
    #[allow(dead_code)]
    pub changes: Vec<Change>,
}

impl Arrived<'_> {
    fn mentions(&self, entity: Label, mention: &[Label; 4]) -> bool {
        self.actor == entity || self.subjects.contains(&entity) || mention.iter().any(|key| self.fields.get(*key) == Some(&Cell::Label(entity)))
    }

    /// The entities the event is about: its actor, its subjects and those its payload names.
    fn about<'a>(&'a self, mention: &'a [Label; 4]) -> impl Iterator<Item = Label> + 'a {
        self.actor.some().into_iter().chain(self.subjects.iter().copied()).chain(mention.iter().filter_map(|key| self.fields.get(*key).and_then(Cell::as_label)))
    }

    fn record(&self) -> MatchedRow {
        MatchedRow {
            event_id: self.text.event_id.as_str().into(),
            event_type: self.event_type,
            tick: self.text.tick,
            actor: self.actor,
            subjects: self.subjects.clone(),
            sequence: self.text.sequence,
            fields: self.fields.clone(),
            payload: self.text.payload.clone(),
        }
    }
}

/// Reads committed world events at the domain's edge: each one's type becomes a label, and one of a type the content
/// waits for is read through NEXUS's typed form into labels and cells.
pub(crate) fn arrive<'a>(events: &'a [Event], compiled: &Compiled, schemas: &mut Arc<Schemas>, names: &mut Names) -> Vec<Arrived<'a>> {
    let mut arrived = Vec::with_capacity(events.len());
    for ev in events {
        let event_type = names.intern(&ev.event_type);
        if !compiled.watched_types.contains(&event_type) {
            arrived.push(Arrived { text: ev, event_type, watched: false, actor: Label::NONE, subjects: Vec::new(), fields: Default::default(), changes: Vec::new() });
            continue;
        }
        let typed = {
            let schemas = Arc::make_mut(schemas);
            names.labels().write(|space| TypedEvent::from_event(ev, schemas, space))
        };
        names.sync();
        let mut fields = Vec::new();
        let changes_label = (!typed.changes.is_empty()).then(|| names.intern(CHANGES_KEY));
        for key in compiled.record_keys(event_type) {
            let cell = match typed.field(key, schemas) {
                // The schema gives the field no slot (a declared schema that does not name it), or the field is the
                // list of changes, which the typed form carries apart.
                Cell::Absent => {
                    let beside = if Some(key) == changes_label { ev.payload.get(CHANGES_KEY) } else { typed.row.rest.as_ref().and_then(|rest| rest.get(names.name(key))) };
                    match beside.cloned() {
                        Some(value) => crate::program::named_cell(&value, names),
                        None => continue,
                    }
                }
                // Text in a slot not declared to hold a name: a condition compares it as one.
                Cell::Data(value) => match value.as_str() {
                    Some(text) => Cell::Label(names.intern(text)),
                    None => Cell::Data(value.clone()),
                },
                other => other.clone(),
            };
            fields.push((key, cell));
        }
        arrived.push(Arrived { text: ev, event_type, watched: true, actor: typed.actor, subjects: typed.subjects, fields: fields.into_iter().collect(), changes: typed.changes });
    }
    arrived
}

/// Who a role can ever be bound to in an instance.
enum RoleReach {
    /// Anyone: the role is bound by a choice, inherited, or a host may give it to another entity.
    Open,
    /// One entity and no other, or nobody (a context role whose key the context does not hold).
    Pinned(Option<Label>),
}

fn role_reach(graph: &CGraph, inst: &InstanceRow, role: Label) -> RoleReach {
    match graph.roles.get(role) {
        Some(r) if !r.replacement_allowed => match &r.mode {
            CRoleMode::Fixed(entity) => RoleReach::Pinned(Some(*entity)),
            CRoleMode::Context(key) => RoleReach::Pinned(inst.context.get(*key).and_then(Cell::as_label)),
            CRoleMode::Dynamic | CRoleMode::Inherited { .. } | CRoleMode::Collective => RoleReach::Open,
        },
        _ => RoleReach::Open,
    }
}

/// Whether `ev` can ever satisfy `leaf` in `inst`, as far as its context goes (its type is the leaf's already).
fn leaf_reached(leaf: &EventLeaf, graph: &CGraph, inst: &InstanceRow, ev: &Arrived) -> bool {
    match &leaf.scope {
        LeafScope::Global => true,
        LeafScope::Instance => inst.targets.iter().any(|t| ev.mentions(*t, &inst.mention_keys)),
        LeafScope::Role(role) => match role_reach(graph, inst, *role) {
            RoleReach::Open => true,
            RoleReach::Pinned(Some(entity)) => ev.mentions(entity, &inst.mention_keys),
            RoleReach::Pinned(None) => false,
        },
    }
}

/// Whether `ev` reaches a condition of `inst` that keeps records, and whether one that consumes could take it.
fn reach(inst: &InstanceRow, graph: &CGraph, leaves: &[EventLeaf], ev: &Arrived) -> (bool, bool) {
    let (mut record, mut consumable) = (false, false);
    for leaf in leaves {
        if leaf_reached(leaf, graph, inst, ev) {
            record |= leaf.keeps_record;
            consumable |= leaf.consume_filter.as_ref().map_or(false, |wanted| wanted.iter().all(|(key, cell)| ev.fields.get(*key) == Some(cell)));
        }
    }
    (record, consumable)
}

/// The rule: what `ev` leaves in a live instance, beside its type. `stale` is told each target the event reached.
fn deliver(inst: &mut InstanceRow, graph: &CGraph, ev: &Arrived, names: &Names, mut stale: impl FnMut(LeafTarget)) {
    let Some(leaves) = graph.subs.leaves.get(&ev.event_type) else {
        return;
    };
    let mut tick = false;
    for leaf in leaves {
        if leaf_reached(leaf, graph, inst, ev) {
            tick |= leaf.scope == LeafScope::Global;
            stale(leaf.target);
        }
    }
    let (record, consumable) = reach(inst, graph, leaves, ev);
    if tick {
        inst.event_last_tick.insert(ev.event_type, ev.text.tick);
    }
    if !record {
        return;
    }
    let signature = graph.subs.signature(ev.event_type, ev.actor, &ev.subjects, &inst.mention_keys, |key| ev.fields.get(key));
    // Events of a kind already left in the world's journal: counted, once each (an event at or before the run's
    // last sequence has been counted).
    if let Some(run) = inst.paged.iter_mut().find(|run| run.signature == signature) {
        if consumable && ev.text.sequence > run.last_sequence && !inst.kept_ids.contains(ev.text.event_id.as_str()) {
            run.count += 1;
            run.last_sequence = ev.text.sequence;
        }
        return;
    }
    if !inst.kept_kinds.contains(&signature) {
        // The first of its kind: kept in full. (An event the instance has a record of is of a kind it has.)
        inst.kept_kinds.insert(signature);
        inst.kept_ids.insert(ev.text.event_id.as_str().into());
        inst.matched.push(ev.record());
    } else if consumable && !inst.kept_ids.contains(ev.text.event_id.as_str()) {
        // A kind the instance has a record of, which a consuming condition could take: the earliest of a run left in
        // the world's journal. An event of a kept kind that no consuming condition can take adds nothing.
        let key: nexus::Text = signature.to_text(names).into();
        let at = inst.paged.partition_point(|run| run.key < key);
        inst.paged.insert(at, PagedRow { key, signature, next: ev.record(), count: 1, last_sequence: ev.text.sequence });
    }
}

/// The reason a candidate that passed every check of its own is left for a later round or epoch (spec 15.2 steps
/// 6 and 8): another occurrence holds one of its exclusion keys, or the epoch's budget is spent.
pub(crate) const EXCLUSION_RESERVED: &str = "EXCLUSION_RESERVED";
pub(crate) const WORK_LIMIT_REACHED: &str = "WORK_LIMIT_REACHED";

/// Why the scheduler left a node unselected. Kept as what it is made of, and written as text only when it changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    Code(&'static str),
    /// A constraint's reason code, or any reason that is made as text.
    Text(nexus::Text),
    /// The node holds suspension tokens.
    Suspended(Vec<Label>),
    /// An `excludes` edge into the node has been achieved.
    Excluded(Label),
}

impl Reason {
    pub fn text(&self, names: &Names) -> String {
        match self {
            Reason::Code(code) => (*code).to_string(),
            Reason::Text(text) => text.to_string(),
            Reason::Suspended(tokens) => {
                let mut tokens: Vec<&str> = tokens.iter().map(|t| names.name(*t)).collect();
                tokens.sort_unstable();
                format!("{}: {}", crate::domain::SUSPENDED, tokens.join(", "))
            }
            Reason::Excluded(edge) => format!("{}: {}", crate::domain::EXCLUDED_BY_EDGE, names.name(*edge)),
        }
    }

    pub fn is(&self, code: &str) -> bool {
        matches!(self, Reason::Code(c) if *c == code)
    }
}

impl From<String> for Reason {
    fn from(text: String) -> Self {
        Reason::Text(text.into())
    }
}

/// One instance's part of a round: its row, and every node (`None`) or the rows of the nodes named.
pub(crate) type RoundPlan = Vec<(u32, Option<Vec<u16>>)>;

fn insert_sorted<T: Ord + Copy>(list: &mut Vec<T>, item: T) -> bool {
    match list.binary_search(&item) {
        Ok(_) => false,
        Err(at) => {
            list.insert(at, item);
            true
        }
    }
}

fn remove_sorted<T: Ord + Copy>(list: &mut Vec<T>, item: T) {
    if let Ok(at) = list.binary_search(&item) {
        list.remove(at);
    }
}

fn type_entity(event_type: Label, entity: Label) -> u64 {
    (u64::from(event_type.raw()) << 32) | u64::from(entity.raw())
}

/// A set of instance rows.
#[derive(Clone, Debug, Default)]
struct RowSet {
    positions: Vec<u32>,
    rows: Vec<u32>,
}

impl RowSet {
    fn contains(&self, row: u32) -> bool {
        self.positions.get(row as usize).copied().unwrap_or(0) != 0
    }

    fn insert(&mut self, row: u32) {
        if self.positions.len() <= row as usize {
            self.positions.resize(row as usize + 1, 0);
        }
        if !self.contains(row) {
            self.positions[row as usize] = self.rows.len() as u32 + 1;
            self.rows.push(row);
        }
    }

    fn remove(&mut self, row: u32) -> bool {
        if !self.contains(row) {
            return false;
        }
        // Both consumers sort by canonical id before use.
        let position = std::mem::take(&mut self.positions[row as usize]);
        let index = (position - 1) as usize;
        self.rows.swap_remove(index);
        if let Some(&moved) = self.rows.get(index) {
            self.positions[moved as usize] = position;
        }
        true
    }
}

/// The index: which instances an event can reach, which candidates are stale, and why each node the scheduler last
/// looked at was left unselected. Instances are named by their rows, nodes by theirs.
#[derive(Clone, Debug, Default)]
pub(crate) struct EventIndex {
    due: Due,
    /// Event type -> the live instances every event of the type reaches.
    by_type: KeyMap<Label, Vec<u32>>,
    /// Event type and entity -> the live instances an event of the type about that entity reaches.
    by_type_entity: KeyMap<u64, Vec<u32>>,
    /// The event types with an entry in `by_type_entity`.
    entity_types: nexus::KeySet<Label>,
    /// Instances all of whose candidates are stale: their own state changed.
    dirty_all: RowSet,
    /// Instance -> the rows of the nodes whose candidates are stale: an event reached a condition of theirs, or they
    /// were left eligible and unselected.
    dirty_nodes: KeyMap<u32, Vec<u16>>,
    /// Instances whose completion is to be looked at again.
    completion_dirty: RowSet,
    entity_cursor: Option<nexus::HookCursor>,
    /// Subject hook -> (instance row, node row) for roles with one possible entity.
    pinned: KeyMap<u64, Vec<(u32, u16)>>,
    relation_cursor: Option<nexus::HookCursor>,
    /// Relationship value -> what a condition on it decides, and in which instance.
    relations: KeyMap<nexus::RelationKey, Vec<(u32, LeafTarget)>>,
    volatile_instances: Vec<u32>,
    volatile_completions: Vec<u32>,
    /// Instance -> why each of its nodes was not selected when the scheduler last evaluated it. A node that was
    /// selected, or has not been evaluated, has no entry.
    reasons: KeyMap<u32, RowReasons>,
    /// The instances whose reasons have changed since the list was last brought up to date.
    relist: Vec<u32>,
    listed: Listing,
    /// The list as it was last given out, kept until a part of it changes.
    given: Option<Arc<Listed>>,
}

#[derive(Clone, Debug, Default)]
struct RowReasons {
    nodes: Vec<(u16, Reason)>,
    listed: Option<Arc<Part>>,
}

// The scheduler writes a row only when its list changes. Snapshots kept by
// selection explanations share the table. Strings are made on inspection.
const LIST_PAGE: usize = 32;
type Page = [Option<Arc<Part>>; LIST_PAGE];
type Explanation = (String, String, String);

#[derive(Debug)]
struct Part {
    instance: Label,
    nodes: Vec<(Label, Reason)>,
    display: std::sync::OnceLock<Vec<(Explanation, Value)>>,
}

impl Part {
    fn display(&self, names: &Names) -> &[(Explanation, Value)] {
        self.display.get_or_init(|| {
            self.nodes.iter().map(|(node, why)| {
                let (i, n, why) = (names.text(self.instance), names.text(*node), why.text(names));
                let value = Value::map([("instance_id", i.as_str().into()), ("node_id", n.as_str().into()), ("reason", why.as_str().into())]);
                ((i, n, why), value)
            }).collect()
        })
    }
}

#[derive(Clone, Debug, Default)]
struct Listing {
    pages: Arc<Vec<Option<Arc<Page>>>>,
    len: usize,
    /// The listed rows in the order of their instances' ids, once read. Another part for a listed row leaves it; a
    /// row that joins the list or leaves it starts another.
    order: Arc<std::sync::OnceLock<Vec<u32>>>,
}

impl Listing {
    /// Whether the list is another list for it.
    fn replace(&mut self, at: u32, part: Option<Arc<Part>>) -> bool {
        let (page, slot) = (at as usize / LIST_PAGE, at as usize % LIST_PAGE);
        let old = self.pages.get(page).and_then(Option::as_ref).and_then(|p| p[slot].as_ref());
        match (old, &part) {
            (None, None) => return false,
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => return false,
            _ => {}
        }
        if old.is_some() != part.is_some() {
            self.order = Default::default();
        }
        self.len -= old.map_or(0, |p| p.nodes.len());
        self.len += part.as_ref().map_or(0, |p| p.nodes.len());
        let pages = Arc::make_mut(&mut self.pages);
        if pages.len() <= page {
            pages.resize_with(page + 1, || None);
        }
        let entries = pages[page].get_or_insert_with(|| Arc::new(std::array::from_fn(|_| None)));
        Arc::make_mut(entries)[slot] = part;
        true
    }

    fn part(&self, at: u32) -> Option<&Arc<Part>> {
        self.pages.get(at as usize / LIST_PAGE)?.as_ref()?[at as usize % LIST_PAGE].as_ref()
    }
}

#[derive(Debug)]
pub(crate) struct Listed {
    listing: Listing,
    names: Names,
}

impl Listed {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Explanation> {
        self.entries().map(|(said, _)| said)
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = &(Explanation, Value)> {
        let order = self.listing.order.get_or_init(|| {
            let mut parts: Vec<_> = (0..(self.listing.pages.len() * LIST_PAGE) as u32)
                .filter_map(|at| Some((self.listing.part(at)?.instance, at))).collect();
            parts.sort_unstable_by(|a, b| self.names.cmp(a.0, b.0));
            parts.into_iter().map(|(_, at)| at).collect()
        });
        order.iter().filter_map(|at| self.listing.part(*at)).flat_map(|p| p.display(&self.names))
    }
}

// Distinguish dependencies even when their wake times and targets coincide.
// Renewing an event window must leave independent wakeups in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ClockKey {
    Boundary,
    Cooldown,
    Window(Label, nexus::Tick),
}

#[derive(Clone, Debug, Default)]
struct Due(std::collections::BTreeSet<(nexus::Tick, u32, LeafTarget, ClockKey)>);

impl Due {
    fn windows(&mut self, at: u32, row: &InstanceRow, graph: &CGraph, kind: Label, next: Option<nexus::Tick>) {
        let Some(windows) = graph.subs.windows.get(&kind) else { return };
        let old = row.event_last_tick.get(kind).copied();
        for &(width, target) in windows {
            let item = |last: nexus::Tick| {
                let end = last.checked_add(width)?.checked_add(1)?;
                Some((end, at, target, ClockKey::Window(kind, width)))
            };
            if let Some(prev) = old.and_then(item) { self.0.remove(&prev); }
            if let Some(due) = next.and_then(item) { self.0.insert(due); }
        }
    }

    fn register(&mut self, at: u32, row: &InstanceRow, graph: &CGraph, active: bool) {
        for &(tick, target) in &graph.subs.boundaries {
            let key = (tick, at, target, ClockKey::Boundary);
            if active { self.0.insert(key); } else { self.0.remove(&key); }
        }
        // Rebuild pending cooldowns when restoring an instance. Several
        // binding keys can share a node and expire on different ticks.
        for occurrence in &row.occurrences {
            let Some(node) = graph.node_row(occurrence.node) else { continue };
            let duration = graph.nodes[node as usize].cooldown_ticks;
            if duration <= 0 { continue; }
            let Some(last) = row.repeat_last_tick.get(occurrence.repeat_key) else { continue };
            if let Some(end) = last.checked_add(duration) {
                let key = (end, at, LeafTarget::Node(node), ClockKey::Cooldown);
                if active { self.0.insert(key); } else { self.0.remove(&key); }
            }
        }
        for &event in graph.subs.windows.keys() {
            let last = if active { row.event_last_tick.get(event).copied() } else { None };
            self.windows(at, row, graph, event, last);
        }
    }
}

/// Marks what `target` names in the instance at `at` as stale.
fn mark(dirty_all: &mut RowSet, dirty_nodes: &mut KeyMap<u32, Vec<u16>>, completion_dirty: &mut RowSet, at: u32, target: LeafTarget) {
    match target {
        LeafTarget::Node(node) => {
            if !dirty_all.contains(at) {
                insert_sorted(dirty_nodes.entry(at).or_default(), node);
            }
        }
        LeafTarget::AllNodes => dirty_all.insert(at),
        LeafTarget::Completion => completion_dirty.insert(at),
        LeafTarget::StateOnly => {}
    }
}

impl EventIndex {
    /// The relationship values the instance's conditions read, and what each decides. A context that names nobody
    /// for a role leaves the condition unknown for good.
    fn relation_keys<'a>(graph: &'a CGraph, inst: &'a InstanceRow) -> impl Iterator<Item = (nexus::RelationKey, LeafTarget)> + 'a {
        graph.subs.relations.iter().filter_map(|&(source, target, dimension, decides)| match (role_reach(graph, inst, source), role_reach(graph, inst, target)) {
            (RoleReach::Pinned(Some(from)), RoleReach::Pinned(Some(to))) => Some((nexus::RelationKey { dimension, from, to }, decides)),
            _ => None,
        })
    }

    /// The index keys an instance is reached by: `(event type, None)` for every event of the type,
    /// `(event type, Some(entity))` for the events of the type about the entity.
    fn keys(graph: &CGraph, inst: &InstanceRow) -> Vec<(Label, Option<Label>)> {
        let mut keys = Vec::new();
        for event_type in &graph.subs.leaf_types {
            for leaf in &graph.subs.leaves[event_type] {
                match &leaf.scope {
                    LeafScope::Global => keys.push((*event_type, None)),
                    LeafScope::Instance => keys.extend(inst.targets.iter().map(|t| (*event_type, Some(*t)))),
                    LeafScope::Role(role) => match role_reach(graph, inst, *role) {
                        RoleReach::Open => keys.push((*event_type, None)),
                        RoleReach::Pinned(Some(entity)) => keys.push((*event_type, Some(entity))),
                        RoleReach::Pinned(None) => {}
                    },
                }
            }
        }
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    /// Takes an instance into the index: a new one, or each one of a restored domain, in the order of their rows.
    /// All its candidates are stale.
    pub fn add_instance(&mut self, compiled: &Compiled, at: u32, inst: &InstanceRow) {
        if inst.status.is_terminal() {
            return;
        }
        let Some(graph) = compiled.graph(inst.graph_row) else {
            return;
        };
        self.due.register(at, inst, graph, true);
        for (event_type, entity) in Self::keys(graph, inst) {
            match entity {
                None => insert_sorted(self.by_type.entry(event_type).or_default(), at),
                Some(entity) => {
                    self.entity_types.insert(event_type);
                    insert_sorted(self.by_type_entity.entry(type_entity(event_type, entity)).or_default(), at)
                }
            };
        }
        for &(role, node) in &graph.subs.pinned {
            if let RoleReach::Pinned(Some(id)) = role_reach(graph, inst, role) {
                insert_sorted(self.pinned.entry(nexus::HookKey::subject(id).raw()).or_default(), (at, node));
            }
        }
        for (key, target) in Self::relation_keys(graph, inst) {
            insert_sorted(self.relations.entry(key).or_default(), (at, target));
        }
        if graph.subs.has_volatile_node() {
            insert_sorted(&mut self.volatile_instances, at);
        }
        if graph.subs.completion_volatile {
            insert_sorted(&mut self.volatile_completions, at);
        }
        self.touch(at);
    }

    /// Takes an instance that has ended out of everything but the record that it exists.
    pub fn drop_instance(&mut self, compiled: &Compiled, at: u32, inst: &InstanceRow) {
        if let Some(graph) = compiled.graph(inst.graph_row) {
            self.due.register(at, inst, graph, false);
            for &(role, node) in &graph.subs.pinned {
                if let RoleReach::Pinned(Some(id)) = role_reach(graph, inst, role) {
                    let key = nexus::HookKey::subject(id).raw();
                    if let Some(rows) = self.pinned.get_mut(&key) {
                        remove_sorted(rows, (at, node));
                        if rows.is_empty() { self.pinned.remove(&key); }
                    }
                }
            }
            for (key, target) in Self::relation_keys(graph, inst) {
                if let Some(rows) = self.relations.get_mut(&key) {
                    remove_sorted(rows, (at, target));
                    if rows.is_empty() { self.relations.remove(&key); }
                }
            }
            for (event_type, entity) in Self::keys(graph, inst) {
                match entity {
                    None => {
                        if let Some(rows) = self.by_type.get_mut(&event_type) {
                            remove_sorted(rows, at);
                        }
                    }
                    Some(entity) => {
                        if let Some(rows) = self.by_type_entity.get_mut(&type_entity(event_type, entity)) {
                            remove_sorted(rows, at);
                        }
                    }
                }
            }
        }
        remove_sorted(&mut self.volatile_instances, at);
        remove_sorted(&mut self.volatile_completions, at);
        self.dirty_all.remove(at);
        self.dirty_nodes.remove(&at);
        self.completion_dirty.remove(at);
        if self.reasons.remove(&at).is_some() {
            self.relist.push(at);
        }
    }

    /// The run of `inst`'s paged events whose next event is `event_id`: its position.
    pub fn run_of(inst: &InstanceRow, event_id: &str) -> Option<usize> {
        inst.paged.iter().position(|run| run.next.event_id.as_str() == event_id)
    }

    /// The event of the run at `run` of `inst` that follows its next one, read back from the world's journal (spec
    /// 28: "paged journal storage"); `None` when the next is the run's last. Reads only. A journal that no longer
    /// holds it is `HISTORY_GAP` (spec 20: "A gap in the event stream shall stop progression until the adapter
    /// restores the missing inputs or a compatible checkpoint").
    pub fn following(compiled: &Compiled, schemas: &mut Arc<Schemas>, names: &mut Names, inst: &InstanceRow, run: usize, world: &dyn WorldView) -> Result<Option<MatchedRow>> {
        let run = &inst.paged[run];
        if run.count <= 1 {
            return Ok(None);
        }
        let Some(graph) = compiled.graph(inst.graph_row) else {
            return Err(NexusError::new(ErrorCode::UnknownReference, format!("graph {} is not in the content", names.name(inst.graph))));
        };
        let missing = |names: &Names| {
            NexusError::new(ErrorCode::HistoryGap, format!("the world's journal no longer holds the events of instance {} after sequence {} up to {}", names.name(inst.id), run.next.sequence, run.last_sequence))
                .with_details(Value::map([("cursor", (run.next.sequence as i64).into()), ("next_sequence", (run.last_sequence as i64).into())]))
        };
        let mut cursor = run.next.sequence;
        loop {
            let (events, next_cursor) = world.events_page_since(cursor)?;
            for ev in arrive(&events, compiled, schemas, names) {
                if ev.text.sequence > run.last_sequence {
                    return Err(missing(names));
                }
                if let Some(leaves) = graph.subs.leaves.get(&ev.event_type) {
                    if reach(inst, graph, leaves, &ev) == (true, true) && graph.subs.signature(ev.event_type, ev.actor, &ev.subjects, &inst.mention_keys, |key| ev.fields.get(key)) == run.signature {
                        return Ok(Some(ev.record()));
                    }
                }
            }
            if events.is_empty() || next_cursor <= cursor || next_cursor >= run.last_sequence {
                return Err(missing(names));
            }
            cursor = next_cursor;
        }
    }

    /// Takes the next event of the run at `run` of `inst` into its records, `following` (from [`Self::following`])
    /// becoming the run's next; the run ends with its last. Returns the id of the event taken in.
    pub fn take_paged(inst: &mut InstanceRow, run: usize, following: Option<MatchedRow>) -> Option<nexus::Text> {
        let taken = match following {
            Some(next) if inst.paged.get(run)?.count > 1 => {
                let run = &mut inst.paged[run];
                run.count -= 1;
                std::mem::replace(&mut run.next, next)
            }
            _ => {
                if run >= inst.paged.len() {
                    return None;
                }
                inst.paged.remove(run).next
            }
        };
        let id = taken.event_id.clone();
        inst.kept_ids.insert(id.clone());
        inst.matched.push(taken);
        Some(id)
    }

    pub fn cooldown(&mut self, at: u32, node: u16, tick: nexus::Tick, duration: nexus::Tick) {
        if duration > 0 {
            if let Some(end) = tick.checked_add(duration) {
                self.due.0.insert((end, at, LeafTarget::Node(node), ClockKey::Cooldown));
            }
        }
    }

    /// The instance's own state changed (a selection, an outcome, an input, an escalation, a deadline): every
    /// candidate of it and its completion are stale.
    pub fn touch(&mut self, at: u32) {
        self.dirty_all.insert(at);
        self.completion_dirty.insert(at);
    }

    /// Puts the committed events, in their order, to the instances: through the index, or to every instance (the
    /// full scan). Either way an instance is left as [`deliver`] says. Returns how many times an event was put to an
    /// instance.
    pub fn route(&mut self, instances: &mut InstanceTable, events: &[Arrived], indexed: bool) -> usize {
        instances.sync();
        let compiled = instances.compiled.clone();
        let EventIndex { due, by_type, by_type_entity, entity_types, dirty_all, dirty_nodes, completion_dirty, .. } = self;
        let mut checks = 0usize;
        let mut put = |instances: &mut InstanceTable, at: u32, ev: &Arrived| {
            let Some(graph) = compiled.graph(instances.row(at).graph_row) else {
                return;
            };
            if !graph.subs.leaves.contains_key(&ev.event_type) {
                return;
            }
            let (row, names) = instances.row_and_names(at);
            due.windows(at, row, graph, ev.event_type, Some(ev.text.tick));
            deliver(row, graph, ev, names, |target| mark(dirty_all, dirty_nodes, completion_dirty, at, target));
        };

        if !indexed {
            for at in 0..instances.row_count() {
                let live = !instances.row(at).status.is_terminal();
                for ev in events {
                    if !instances.row(at).seen_events.contains(ev.event_type) {
                        instances.row_mut(at).seen_events.insert(ev.event_type);
                    }
                    if live {
                        checks += 1;
                        put(instances, at, ev);
                    }
                }
            }
            return checks;
        }

        instances.broadcast(events.iter().map(|ev| ev.event_type));
        let mut reached: Vec<u32> = Vec::new();
        for ev in events {
            if !ev.watched {
                continue;
            }
            // The event, to the instances it can reach.
            reached.clear();
            if let Some(everywhere) = by_type.get(&ev.event_type) {
                reached.extend(everywhere);
            }
            if entity_types.contains(&ev.event_type) {
                let before = reached.len();
                let mention = compiled.mention_keys;
                for entity in ev.about(&mention) {
                    if let Some(rows) = by_type_entity.get(&type_entity(ev.event_type, entity)) {
                        for at in rows {
                            if reached[..before].binary_search(at).is_err() {
                                reached.push(*at);
                            }
                        }
                    }
                }
                if reached.len() > before + 1 {
                    reached[before..].sort_unstable();
                    reached.dedup();
                }
            }
            for at in &reached {
                checks += 1;
                put(instances, *at, ev);
            }
        }
        checks
    }

    /// Puts events to the one instance in row `at`, as the full scan would: an instance started by a firing an
    /// earlier epoch kept is given the event that starts it.
    pub fn route_to(&mut self, instances: &mut InstanceTable, at: u32, events: &[Arrived]) {
        instances.sync();
        let compiled = instances.compiled.clone();
        for ev in events {
            if !instances.row(at).seen_events.contains(ev.event_type) {
                instances.row_mut(at).seen_events.insert(ev.event_type);
            }
            let Some(graph) = compiled.graph(instances.row(at).graph_row) else { continue };
            if instances.row(at).status.is_terminal() || !graph.subs.leaves.contains_key(&ev.event_type) {
                continue;
            }
            let (row, names) = instances.row_and_names(at);
            self.due.windows(at, row, graph, ev.event_type, Some(ev.text.tick));
            deliver(row, graph, ev, names, |_| {});
        }
        self.touch(at);
    }

    /// Each provider answers for the whole interval since the previous
    /// evaluation. Lost history, a branch switch or lack of support wakes
    /// every pinned dependency. Marks persist across suspension and budgets.
    fn poll_entities(&mut self, world: &dyn WorldView, names: &Names) {
        if self.pinned.is_empty() { return; }
        let hooks = world.entity_hooks(self.entity_cursor, names.labels());
        self.entity_cursor = hooks.as_ref().map(|h| h.through);
        let mut wake = |rows: &Vec<(u32, u16)>| {
            for &(at, node) in rows {
                if !self.dirty_all.contains(at) {
                    insert_sorted(self.dirty_nodes.entry(at).or_default(), node);
                }
            }
        };
        match hooks.and_then(|h| h.changed) {
            None => self.pinned.values().for_each(wake),
            Some(changed) => for key in changed {
                if let Some(rows) = self.pinned.get(&key.raw()) { wake(rows); }
            },
        }
    }

    /// As [`Self::poll_entities`], for the relationship values conditions read.
    fn poll_relations(&mut self, world: &dyn WorldView, names: &Names) {
        if self.relations.is_empty() { return; }
        let hooks = world.relation_hooks(self.relation_cursor, names.labels());
        self.relation_cursor = hooks.as_ref().map(|h| h.through);
        let EventIndex { relations, dirty_all, dirty_nodes, completion_dirty, .. } = self;
        let mut wake = |rows: &Vec<(u32, LeafTarget)>| {
            for &(at, target) in rows {
                mark(dirty_all, dirty_nodes, completion_dirty, at, target);
            }
        };
        match hooks.and_then(|h| h.changed) {
            None => relations.values().for_each(wake),
            Some(changed) => for key in changed {
                if let Some(rows) = relations.get(&key) { wake(rows); }
            },
        }
    }

    /// What the next round evaluates, in the order of the instances' ids, and takes it off the stale record: with
    /// the index, the stale candidates and the volatile nodes of the running instances; without, every node of every
    /// running instance. An instance that is not running keeps its marks until it is: a suspension and a resumption
    /// change nothing a candidate depends on, and what arrives in between is waiting when the instance runs again.
    pub fn take_plan(&mut self, instances: &InstanceTable, indexed: bool, world: &dyn WorldView) -> RoundPlan {
        let mut plan = Vec::new();
        if !indexed {
            self.due.0.clear();
            for at in instances.rows_in_order() {
                if instances.row(at).status == InstanceStatus::Running {
                    self.dirty_all.remove(at);
                    self.dirty_nodes.remove(&at);
                    plan.push((at, None));
                }
            }
            return plan;
        }
        let now = world.tick();
        while self.due.0.first().is_some_and(|entry| entry.0 <= now) {
            let (_, at, target, _) = self.due.0.pop_first().unwrap();
            mark(&mut self.dirty_all, &mut self.dirty_nodes, &mut self.completion_dirty, at, target);
        }
        self.poll_entities(world, &instances.names);
        self.poll_relations(world, &instances.names);
        let mut rows: Vec<u32> = self.dirty_all.rows.iter().chain(self.dirty_nodes.keys()).chain(self.volatile_instances.iter()).copied().collect();
        rows.sort_unstable();
        rows.dedup();
        let names = &instances.names;
        rows.sort_by(|a, b| names.cmp(instances.row(*a).id, instances.row(*b).id));
        for at in rows {
            let inst = instances.row(at);
            if inst.status != InstanceStatus::Running {
                continue;
            }
            if self.dirty_all.remove(at) {
                self.dirty_nodes.remove(&at);
                plan.push((at, None));
                continue;
            }
            let mut nodes = self.dirty_nodes.remove(&at).unwrap_or_default();
            if let Some(graph) = instances.compiled.graph(inst.graph_row) {
                if !graph.subs.volatile_nodes.is_empty() {
                    nodes.extend(&graph.subs.volatile_nodes);
                    nodes.sort_unstable();
                    nodes.dedup();
                }
            }
            if !nodes.is_empty() {
                plan.push((at, Some(nodes)));
            }
        }
        plan
    }

    /// The running instances whose completion is looked at this epoch, in the order of their ids, taken off the
    /// record.
    pub fn take_completions(&mut self, instances: &InstanceTable, indexed: bool) -> Vec<u32> {
        let running = |at: u32| instances.row(at).status == InstanceStatus::Running;
        let rows: Vec<u32> = if indexed {
            let mut rows: Vec<u32> = self.completion_dirty.rows.iter().chain(self.volatile_completions.iter()).copied().filter(|at| running(*at)).collect();
            rows.sort_unstable();
            rows.dedup();
            let names = &instances.names;
            rows.sort_by(|a, b| names.cmp(instances.row(*a).id, instances.row(*b).id));
            rows
        } else {
            instances.rows_in_order().filter(|at| running(*at)).collect()
        };
        for at in &rows {
            self.completion_dirty.remove(*at);
        }
        rows
    }

    /// The scheduler evaluated the node and did not make it a candidate: why.
    pub fn set_reason(&mut self, at: u32, node: u16, reason: Reason) {
        let row = self.reasons.entry(at).or_default();
        match row.nodes.binary_search_by_key(&node, |entry| entry.0) {
            Ok(i) => {
                if row.nodes[i].1 == reason {
                    return;
                }
                row.nodes[i].1 = reason;
            }
            Err(i) => {
                row.nodes.insert(i, (node, reason));
            }
        }
        row.listed = None;
        self.relist.push(at);
    }

    /// The node is a candidate, or was selected: it has no reason for being left.
    pub fn clear_reason(&mut self, at: u32, node: u16) {
        if let Some(row) = self.reasons.get_mut(&at) {
            if let Ok(i) = row.nodes.binary_search_by_key(&node, |entry| entry.0) {
                row.nodes.remove(i);
                row.listed = None;
                self.relist.push(at);
            }
        }
    }

    /// The node passed every check of its own and was left unselected for `reason`, which another instance's
    /// outcome or a later budget can lift: it is evaluated again in the next round, whatever else changes.
    pub fn leave_eligible(&mut self, at: u32, node: u16, reason: Reason) {
        self.set_reason(at, node, reason);
        insert_sorted(self.dirty_nodes.entry(at).or_default(), node);
    }

    /// Why each node of each running instance was left unselected when the scheduler last evaluated it, in instance
    /// and node order, and how many nodes that is. The list is kept and brought up to date for the instances whose
    /// reasons or whose rows have changed since it was last asked for; nothing else is read.
    pub fn unselected(&mut self, instances: &mut InstanceTable) -> (Option<Arc<Listed>>, usize) {
        let mut rows = instances.take_changed(crate::table::LISTING);
        rows.append(&mut self.relist);
        rows.sort_unstable();
        rows.dedup();
        for at in rows {
            let inst = instances.row(at);
            let part = match (self.reasons.get_mut(&at), instances.compiled.graph(inst.graph_row)) {
                (Some(row), Some(graph)) if !row.nodes.is_empty() && inst.is_running() => {
                    Some(row.listed.get_or_insert_with(|| Arc::new(Part {
                        instance: inst.id,
                        nodes: row.nodes.iter().map(|(node, reason)| {
                            (graph.nodes[*node as usize].label, reason.clone())
                        }).collect(),
                        display: Default::default(),
                    })).clone())
                }
                _ => None,
            };
            if self.listed.replace(at, part) {
                self.given = None;
            }
        }
        if self.given.is_none() && self.listed.len != 0 {
            self.given = Some(Arc::new(Listed {
                listing: self.listed.clone(),
                names: instances.names.clone(),
            }));
        }
        (self.given.clone(), self.listed.len)
    }
}

#[cfg(test)]
mod listing_tests {
    use super::*;

    #[test]
    fn snapshots_keep_old_reasons_in_instance_order_across_page_writes() {
        let mut names = Names::default();
        let a = names.intern("instance:2");
        let b = names.intern("instance:10");
        let node = names.intern("node");
        let part = |instance, why| Some(Arc::new(Part {
            instance, nodes: vec![(node, Reason::Code(why))], display: Default::default(),
        }));
        let mut listing = Listing::default();
        listing.replace(0, part(a, "held"));
        listing.replace(32, part(b, "waiting"));
        let first = Listed { names: names.clone(), listing: listing.clone() };
        listing.replace(32, part(b, "blocked"));
        assert!(Arc::ptr_eq(first.listing.pages[0].as_ref().unwrap(), listing.pages[0].as_ref().unwrap()));
        listing.replace(0, None);
        assert_eq!(listing.len, 1);
        let next = Listed { names, listing };
        assert_eq!(first.iter().map(|p| p.2.as_str()).collect::<Vec<_>>(), ["waiting", "held"]);
        assert_eq!(next.iter().map(|p| p.2.as_str()).collect::<Vec<_>>(), ["blocked"]);
    }
}
