//! Read-only world view contract and standalone `ReferenceNarrativeWorld` (spec 3, 20, AT-44).

use nexus::provider::PUBLIC_POLICY;
use nexus::{ErrorCode, Event, NexusError, Result, Tick, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Read-only world provider view consumed by OMEN predicates and role resolution (spec 20, AT-41).
///
/// The questions are the world's to answer (spec 9.2 predicate families; AGENTS.md rule 1: facts belong to whoever
/// fills the world slot), each through the shared query in [`crate::nexus_world::ProviderView`]: availability
/// (`EntityAvailable`), an attribute of an entity (`EntityAttr`: entity attribute, and anything the world publishes
/// as one, such as a membership), the entities of a type (`EntitiesOfType`), a relationship dimension
/// (`Relationship`), what an observer knows (`ObserverKnows`) and a world fact (`WorldFact`: a quantity, a count,
/// a threshold, anything the world states under its own name). OMEN compares an answer for equality, or a
/// relationship for "at least", and adds no operator of its own: a comparison, a count or a condition on the event
/// that matched a trigger is the world's predicate for now. The operators of spec 9.1 are specified and not built.
pub trait WorldView {
    /// Optional NEXUS subject hooks for entity type and availability.
    /// Views unable to account for every write must keep the default.
    fn entity_hooks(&self, _after: Option<nexus::HookCursor>, _labels: &nexus::Labels) -> Option<nexus::EntityHooks> {
        None
    }

    /// Optional NEXUS hooks for relationship values, under the same terms.
    fn relation_hooks(&self, _after: Option<nexus::HookCursor>, _labels: &nexus::Labels) -> Option<nexus::RelationHooks> {
        None
    }

    fn world_id(&self) -> &str;
    /// The world provider's instance identifier for external entity references (spec 6: "Every external reference
    /// shall include provider ID, world ID, entity type, and entity ID"). Defaults to `world_id()`.
    fn provider_id(&self) -> &str {
        self.world_id()
    }
    fn tick(&self) -> Tick;
    fn revision(&self) -> u64;
    /// The world provider's opaque revision token at the current frontier (NEXUS §4 `Frontier.revision`; OMEN spec
    /// 16 "expected provider revision where applicable"). Defaults to `r<revision>` for views that carry only a
    /// numeric revision; `ProviderView` answers the provider's exact `Frontier.revision`.
    fn provider_revision(&self) -> String {
        format!("r{}", self.revision())
    }
    fn cursor(&self) -> u64;
    fn capabilities(&self) -> BTreeSet<String>;
    fn entity_available(&self, entity_id: &str) -> Option<bool>;
    fn entity_attr(&self, entity_id: &str, key: &str) -> Option<Value>;
    fn entities_of_type(&self, entity_type: &str) -> Vec<String>;
    /// What the world says of the entity's type (spec 11: "A role definition shall specify entity type"; 11.1 step 4:
    /// "Apply type, availability, and eligibility predicates"). The default reads `entities_of_type` as the world's
    /// whole list of the entities of that type: listed, the entity is of the type; not listed, it is not, also when the
    /// list is empty (the world holds no entity of the type). A world that cannot answer now (a read that failed)
    /// answers [`EntityTypeAnswer::CannotSay`], which binds nothing (spec 9.1: "An unknown value shall not authorize a
    /// selection"). A world that keeps no entity types (a game's own world need not; rule 1) declares so with
    /// [`EntityTypeAnswer::NotAnswered`] (spec 20: "Use structured capability declarations for optional operations"),
    /// and a role's type then refuses nothing.
    fn entity_type_answer(&self, entity_id: &str, entity_type: &str) -> EntityTypeAnswer {
        EntityTypeAnswer::from_listed(entity_id, &self.entities_of_type(entity_type))
    }
    fn relationship(&self, src: &str, dst: &str, dimension: &str) -> Option<i64>;
    fn observer_knows(&self, observer_id: &str, fact_id: &str) -> Option<bool>;
    fn fact(&self, key: &str) -> Option<Value>;
    /// The world's committed events after `after_cursor`, as NEXUS events: one type for every part (rule 2).
    fn events_since(&self, after_cursor: u64) -> Vec<Event>;

    /// The committed events after `after_cursor` and the cursor the next read starts from (spec 19.1 steps 1 to 3,
    /// 20). The default is a journal that shows everything it has: the sequences must follow the cursor without a
    /// gap, and one that does not is `HISTORY_GAP` (spec 22.2; AT-33); the cursor is the last event's. A view over a
    /// provider that withholds what an observer may not read answers the page's own cursor, which advances past the
    /// events withheld (NEXUS §10, I-16).
    /// Returns a read-only view pinned to an earlier committed frontier so an interrupted epoch can resume
    /// against its original snapshot before a newer frontier is processed (spec 19.1, NEXUS §8). Returns
    /// `UNSUPPORTED` when the view does not retain historical snapshots, or `STALE_CURSOR` when the requested
    /// snapshot has expired (spec 20).
    /// Verifies the underlying provider frontier is reachable before mutating narrative state (spec 22.2:
    /// `PROVIDER_UNAVAILABLE`). Default succeeds for in-memory views.
    fn check_frontier_available(&self) -> Result<()> {
        Ok(())
    }

    /// True when this view supports pinning a consistent epoch snapshot and rolling back/restarting uncommitted
    /// evaluation on snapshot expiry or frontier drift (spec 20).
    fn supports_snapshot_restart(&self) -> bool {
        false
    }

    /// Pins this view to the provider's current frontier for the duration of one epoch (spec 20).
    fn snapshot_for_epoch<'a>(&'a self) -> Result<Option<Box<dyn WorldView + 'a>>> {
        Ok(None)
    }

    /// Non-`None` when a pinned epoch snapshot expired (`STALE_CURSOR`) or drifted (`FRONTIER_DRIFT`) mid-epoch.
    fn snapshot_expired_reason(&self) -> Option<String> {
        None
    }

    fn at_frontier<'a>(&'a self, _frontier: &nexus::Frontier) -> Result<Box<dyn WorldView + 'a>> {
        Err(NexusError::new(ErrorCode::Unsupported, "world view does not serve historical frontiers"))
    }

    fn events_page_since(&self, after_cursor: u64) -> Result<(Vec<Event>, u64)> {
        let events = self.events_since(after_cursor);
        if let Some((expected, got)) = skipped_sequence(after_cursor, &events) {
            return Err(history_gap(after_cursor, expected, got));
        }
        let next_cursor = events.last().map_or(after_cursor, |e| e.sequence);
        Ok((events, next_cursor))
    }
}

/// What a world says of an entity's type, for a role's type check (spec 11, 11.1 step 4). See
/// [`WorldView::entity_type_answer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityTypeAnswer {
    /// The entity is of the type.
    Of,
    /// The entity is not of the type: the world holds it as another, or holds no entity of the type.
    NotOf,
    /// The world answers for types and cannot say now (a read failed): an unknown, which binds nothing (spec 9.1).
    CannotSay,
    /// The world declares that it does not answer for entity types (spec 20; rule 1): the type refuses nothing.
    NotAnswered,
}

impl EntityTypeAnswer {
    /// The answer a world's whole list of the entities of a type gives: listed is [`Self::Of`], else [`Self::NotOf`].
    pub fn from_listed(entity_id: &str, listed: &[String]) -> Self {
        if listed.iter().any(|e| e == entity_id) {
            EntityTypeAnswer::Of
        } else {
            EntityTypeAnswer::NotOf
        }
    }
}

/// The first sequence a read from `after_cursor` skips: the one expected and the one found after it.
pub(crate) fn skipped_sequence(after_cursor: u64, events: &[Event]) -> Option<(u64, u64)> {
    let mut expected = after_cursor + 1;
    for ev in events {
        if ev.sequence > expected {
            return Some((expected, ev.sequence));
        }
        expected = ev.sequence + 1;
    }
    None
}

/// The error a view answers when its journal has lost an event (`HISTORY_GAP`, spec 22.2), naming the cursor the
/// read started from and the sequence that follows the gap.
pub(crate) fn history_gap(after_cursor: u64, expected: u64, got: u64) -> NexusError {
    NexusError::new(ErrorCode::HistoryGap, format!("world event {got} follows cursor {after_cursor}: event {expected} is missing")).with_details(Value::map([
        ("cursor", (after_cursor as i64).into()),
        ("expected_sequence", (expected as i64).into()),
        ("next_sequence", (got as i64).into()),
    ]))
}

#[derive(Clone, Debug)]
pub struct RefEntity {
    pub id: String,
    pub etype: String,
    pub available: bool,
    pub attrs: BTreeMap<nexus::Text, Value>,
}

/// A table of the standalone provider with a bounded history of the writes that change its public answers.
/// An arbitrary edit through the public mutable view invalidates the history.
#[derive(Clone, Debug)]
pub struct ReferenceTable<K, V> {
    rows: BTreeMap<K, V>,
    through: nexus::HookCursor,
    writes: std::collections::VecDeque<(nexus::HookCursor, K)>,
}

pub type ReferenceEntities = ReferenceTable<String, RefEntity>;
/// Keyed `(from, to, dimension)`.
pub type ReferenceRelationships = ReferenceTable<(String, String, String), i64>;

impl<K, V> Default for ReferenceTable<K, V> {
    fn default() -> Self {
        Self { rows: Default::default(), through: nexus::HookCursor::fresh(), writes: Default::default() }
    }
}

impl<K, V> ReferenceTable<K, V> {
    fn changed(&mut self, key: K) {
        if self.writes.len() == 256 { self.writes.pop_front(); }
        self.writes.push_back((self.through, key));
        self.through = nexus::HookCursor::fresh();
    }

    /// What was written since the cursor, as hooks on it; a name the labels do not hold is one nobody watches.
    fn since<H>(&self, after: Option<nexus::HookCursor>, hook: impl Fn(&K) -> Option<H>) -> Option<Vec<H>> {
        let cursor = after?;
        if cursor == self.through { return Some(Vec::new()); }
        let n = self.writes.iter().rev().position(|(start, _)| *start == cursor)?;
        Some(self.writes.iter().rev().take(n + 1).filter_map(|(_, key)| hook(key)).collect())
    }
}

impl<K, V> std::ops::Deref for ReferenceTable<K, V> {
    type Target = BTreeMap<K, V>;
    fn deref(&self) -> &Self::Target { &self.rows }
}

impl<K, V> std::ops::DerefMut for ReferenceTable<K, V> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.writes.clear();
        self.through = nexus::HookCursor::fresh();
        &mut self.rows
    }
}

/// Standalone deterministic variable/entity world provider (spec 3, 29, AT-44).
/// Runs OMEN without EDICT, ANIMUS, or any graphical host.
#[derive(Clone, Debug)]
pub struct ReferenceNarrativeWorld {
    pub world_id: String,
    pub tick: Tick,
    pub revision: u64,
    pub capabilities: BTreeSet<String>,
    pub entities: ReferenceEntities,
    pub relationships: ReferenceRelationships,
    pub beliefs: BTreeMap<(String, String), bool>,
    pub facts: BTreeMap<nexus::Text, Value>,
    pub events: Vec<Event>,
    next_seq: u64,
    /// Optional fault injection: skip this sequence to test AT-33 history gap detection.
    pub inject_gap_at: Option<u64>,
}

impl ReferenceNarrativeWorld {
    pub fn new(world_id: &str) -> Self {
        ReferenceNarrativeWorld {
            world_id: world_id.into(),
            tick: 0,
            revision: 0,
            capabilities: BTreeSet::from([
                nexus::cap::STATE_QUERY.into(),
                nexus::cap::HISTORY_READ.into(),
                nexus::cap::ACTION_SUBMIT.into(),
                nexus::cap::PRESENTATION_DISCLOSE.into(),
            ]),
            entities: ReferenceEntities::default(),
            relationships: ReferenceRelationships::default(),
            beliefs: BTreeMap::new(),
            facts: BTreeMap::new(),
            events: Vec::new(),
            next_seq: 1,
            inject_gap_at: None,
        }
    }

    pub fn add_entity(&mut self, id: &str, etype: &str, available: bool) {
        self.entities.changed(id.into());
        self.entities.rows.insert(
            id.into(),
            RefEntity { id: id.into(), etype: etype.into(), available, attrs: BTreeMap::new() },
        );
        self.revision += 1;
    }

    pub fn set_available(&mut self, id: &str, available: bool) {
        if let Some(e) = self.entities.rows.get_mut(id) {
            e.available = available;
            self.entities.changed(id.into());
            self.revision += 1;
        }
    }

    pub fn set_attr(&mut self, id: &str, key: &str, val: Value) {
        if let Some(e) = self.entities.rows.get_mut(id) {
            e.attrs.insert(key.into(), val);
            self.revision += 1;
        }
    }

    pub fn set_relationship(&mut self, src: &str, dst: &str, dim: &str, val: i64) {
        let key: (String, String, String) = (src.into(), dst.into(), dim.into());
        self.relationships.changed(key.clone());
        self.relationships.rows.insert(key, val);
        self.revision += 1;
    }

    pub fn set_belief(&mut self, observer: &str, fact_id: &str, knows: bool) {
        self.beliefs.insert((observer.into(), fact_id.into()), knows);
        self.revision += 1;
    }

    pub fn set_fact(&mut self, key: &str, val: Value) {
        self.facts.insert(key.into(), val);
        self.revision += 1;
    }

    pub fn emit_event(&mut self, event_type: &str, payload: Value) -> u64 {
        self.emit_event_with(event_type, None, Vec::new(), payload)
    }

    pub fn emit_event_with(
        &mut self,
        event_type: &str,
        actor_id: Option<&str>,
        subject_ids: Vec<String>,
        payload: Value,
    ) -> u64 {
        let mut seq = self.next_seq;
        if self.inject_gap_at == Some(seq) {
            seq += 1;
            self.inject_gap_at = None;
        }
        self.next_seq = seq + 1;
        self.revision += 1;
        self.events.push(Event {
            event_id: format!("{}:event:{seq}", self.world_id),
            source: self.world_id.clone(),
            sequence: seq,
            tick: self.tick,
            event_type: event_type.into(),
            actor_id: actor_id.map(str::to_string),
            subject_ids,
            payload,
            cause_event_ids: Vec::new(),
            correlation_id: None,
            visibility: PUBLIC_POLICY.into(),
            schema_version: 1,
        });
        seq
    }

    pub fn advance_tick(&mut self, delta: Tick) {
        self.tick += delta;
    }
}

impl WorldView for ReferenceNarrativeWorld {
    fn entity_hooks(&self, after: Option<nexus::HookCursor>, labels: &nexus::Labels) -> Option<nexus::EntityHooks> {
        let changed = self.entities.since(after, |id| labels.find(id).map(nexus::HookKey::subject));
        Some(nexus::EntityHooks { through: self.entities.through, changed })
    }

    fn relation_hooks(&self, after: Option<nexus::HookCursor>, labels: &nexus::Labels) -> Option<nexus::RelationHooks> {
        let changed = self.relationships.since(after, |(from, to, dimension)| {
            Some(nexus::RelationKey { dimension: labels.find(dimension)?, from: labels.find(from)?, to: labels.find(to)? })
        });
        Some(nexus::RelationHooks { through: self.relationships.through, changed })
    }

    fn world_id(&self) -> &str {
        &self.world_id
    }
    fn tick(&self) -> Tick {
        self.tick
    }
    fn revision(&self) -> u64 {
        self.revision
    }
    fn cursor(&self) -> u64 {
        self.events.last().map_or(0, |e| e.sequence)
    }
    fn capabilities(&self) -> BTreeSet<String> {
        self.capabilities.clone()
    }
    fn entity_available(&self, entity_id: &str) -> Option<bool> {
        self.entities.get(entity_id).map(|e| e.available)
    }
    fn entity_attr(&self, entity_id: &str, key: &str) -> Option<Value> {
        self.entities.get(entity_id)?.attrs.get(key).cloned()
    }
    fn entities_of_type(&self, entity_type: &str) -> Vec<String> {
        self.entities.values().filter(|e| e.etype == entity_type).map(|e| e.id.clone()).collect()
    }
    fn entity_type_answer(&self, entity_id: &str, entity_type: &str) -> EntityTypeAnswer {
        // The reference world holds every entity it has, each with its one type.
        match self.entities.get(entity_id) {
            Some(e) if e.etype == entity_type => EntityTypeAnswer::Of,
            _ => EntityTypeAnswer::NotOf,
        }
    }
    fn relationship(&self, src: &str, dst: &str, dimension: &str) -> Option<i64> {
        self.relationships.get(&(src.into(), dst.into(), dimension.into())).copied()
    }
    fn observer_knows(&self, observer_id: &str, fact_id: &str) -> Option<bool> {
        self.beliefs.get(&(observer_id.into(), fact_id.into())).copied()
    }
    fn fact(&self, key: &str) -> Option<Value> {
        self.facts.get(key).cloned()
    }
    fn events_since(&self, after_cursor: u64) -> Vec<Event> {
        self.events.iter().filter(|e| e.sequence > after_cursor).cloned().collect()
    }
}
