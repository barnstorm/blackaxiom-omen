//! OMEN's own storage for graph instances (spec 7.2): a table of rows.
//!
//! An instance is a row. What the record of an instance says in text (which node, which role, which entity, which
//! gate) the row holds as labels ([`nexus::Label`]); what it counts per node, per role or per event type is a short
//! table keyed by label; its occurrences, obligations, assertions and disclosures are rows of their own, in the order
//! of their ids. The scheduler, the routing of world events and the compiled conditions read and write rows and
//! nothing else.
//!
//! The text record ([`GraphInstance`]) is the edge form: what a checkpoint and the state hash are written from
//! ([`GraphInstance::to_value`], unchanged), what an explanation, an observer's view and the invariant check read, and
//! what a host reads through [`InstanceTable::get`]. [`InstanceRow::to_text`] writes it from a row and
//! [`InstanceRow::from_text`] reads it back; a row written and read back is the row it was.
//!
//! A procedure that has not been moved onto rows yet works on the text record of the instance it touches
//! ([`InstanceTable::get_mut`]): the record is made from the row when first asked for, and the row is made again from
//! it ([`InstanceTable::sync`]) before anything reads rows. The row is the storage; the record is a working copy
//! that lasts as long as the procedure's use of it.

use crate::compiled::Compiled;
use crate::names::{LabelMap, LabelSet, Names};
use crate::program::{cell_value, named_cell, Bound};
use crate::schema::AssertionKind;
use crate::state::{
    AssertionRecord, BindingRecord, DisclosureRecord, GraphInstance, InstanceStatus, MatchedEvent, ObligationRecord, ObligationStatus, Occurrence, OccurrenceStatus, PagedRun,
};
use crate::state::ExternalRequest;
use nexus::{Cell, KeyMap, KeySet, Label, Text, Tick, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

/// The row of a graph that is not in the content (an archived definition, spec 27.4).
pub(crate) const NO_GRAPH: u32 = u32::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BindingRow {
    pub role: Label,
    pub entities: Vec<Label>,
    /// `(old, new, cause, tick)` for each replacement (spec 11, AT-11).
    pub history: Vec<(Vec<Label>, Vec<Label>, Text, Tick)>,
}

// Runtime records share a counter, not the vocabulary. The prefix belongs
// to the column type. Only opaque imported ids need backing storage.
macro_rules! record_id {
    ($name:ident, $prefix:literal) => {
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub(crate) enum $name {
            Row(u64),
            Imported(Arc<str>),
        }
        impl $name {
            pub(crate) fn parse(id: &str) -> Self {
                if let Some(digits) = id.strip_prefix(concat!($prefix, ":")) {
                    if !digits.starts_with('+') && (digits.len() == 1 || !digits.starts_with('0')) {
                        if let Ok(n) = digits.parse() {
                            return Self::Row(n);
                        }
                    }
                }
                Self::Imported(id.into())
            }

            pub(crate) fn text(&self) -> String {
                match self {
                    Self::Row(n) => format!(concat!($prefix, ":{}"), n),
                    Self::Imported(id) => id.to_string(),
                }
            }
        }
    };
}

record_id!(OccurrenceId, "occurrence");
record_id!(RequestId, "request");
record_id!(ObligationId, "obligation");

impl OccurrenceId {
    // The public record orders by spelling ("10" precedes "2"). Compare
    // decimal digits in place, without allocating a string for each probe.
    fn cmp_text(&self, other: &str) -> std::cmp::Ordering {
        let mut n = match self {
            Self::Imported(id) => return id.as_ref().cmp(other),
            Self::Row(n) => *n,
        };
        let Some(digits) = other.strip_prefix("occurrence:") else {
            return "occurrence:".cmp(other);
        };
        let mut buf = [0u8; 20];
        let mut start = buf.len();
        loop {
            start -= 1;
            buf[start] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 { break; }
        }
        buf[start..].cmp(digits.as_bytes())
    }
}
record_id!(AssertionId, "assertion");
record_id!(DisclosureId, "disclosure");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OccurrenceRow {
    pub id: OccurrenceId,
    /// The number of the id (`occurrence:12` is 12): the order in which occurrences were made.
    pub number: u64,
    pub instance: Label,
    pub node: Label,
    pub status: OccurrenceStatus,
    pub bindings: Bound,
    pub selected_tick: Tick,
    pub deadline_tick: Option<Tick>,
    /// [`Label::NONE`] until the occurrence ends with an outcome.
    pub outcome: Label,
    pub exclusion_keys: Vec<Label>,
    pub requests: Vec<RequestId>,
    pub suspension_tokens: LabelSet,
    pub visibility: Label,
    pub repeat_key: Label,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ObligationRow {
    pub id: ObligationId,
    pub def: Label,
    pub instance: Label,
    pub opening_occurrence: OccurrenceId,
    pub opening_event_id: Option<Text>,
    pub relevant_bindings: Bound,
    pub status: ObligationStatus,
    pub disposition: Label,
    pub created_tick: Tick,
    pub deadline_tick: Tick,
    pub deadline_expired_tick: Option<Tick>,
    pub closure_required: bool,
    pub applied_escalations: LabelSet,
    pub priority: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AssertionRow {
    pub id: AssertionId,
    pub proposition: Label,
    pub perspective: Label,
    pub kind: AssertionKind,
    pub supporting_refs: Vec<Text>,
    pub creation_event_id: Option<Text>,
    pub active: bool,
    pub created_tick: Tick,
    pub supersedes: Option<AssertionId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisclosureRow {
    pub id: DisclosureId,
    pub audience: Label,
    pub content_ref: Label,
    pub request: RequestId,
    pub acknowledged: bool,
    pub ack_tick: Tick,
    pub permitted_facts: Vec<Label>,
    pub perspective: Label,
    /// The host's acknowledgment, as it gave it: a message, kept whole.
    pub ack_payload: Value,
}

/// The record of a committed world event an instance keeps (spec 9.3). The header is labels; the payload's fields
/// are cells, read by a condition as numbers. The event's id and its payload as the world wrote it are kept beside
/// them for the record that is saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MatchedRow {
    pub event_id: Text,
    pub event_type: Label,
    pub tick: Tick,
    pub actor: Label,
    pub subjects: Vec<Label>,
    pub sequence: u64,
    /// The fields of the payload a condition can read ([`Compiled::record_keys`]), by the label of each one's name.
    pub fields: LabelMap<Cell>,
    pub payload: Value,
}

impl MatchedRow {
    pub fn field(&self, key: Label) -> Option<&Cell> {
        self.fields.get(key)
    }

    /// Whether the event is about `entity`: its actor, one of its subjects, or the entity one of the payload fields
    /// that name whom an event is about holds (`mention`: the labels of those field names).
    pub fn mentions(&self, entity: Label, mention: &[Label; 4]) -> bool {
        self.actor == entity || self.subjects.contains(&entity) || mention.iter().any(|key| self.fields.get(*key) == Some(&Cell::Label(entity)))
    }

    pub fn from_text(ev: &MatchedEvent, names: &mut Names, compiled: &Compiled) -> MatchedRow {
        let event_type = names.intern(&ev.event_type);
        MatchedRow {
            event_id: ev.event_id.as_str().into(),
            event_type,
            tick: ev.tick,
            actor: ev.actor_id.as_deref().map_or(Label::NONE, |a| names.intern(a)),
            subjects: names.intern_all(&ev.subject_ids),
            sequence: ev.sequence,
            fields: compiled.record_fields(event_type, &ev.payload, names),
            payload: ev.payload.clone(),
        }
    }

    pub fn to_text(&self, names: &Names) -> MatchedEvent {
        MatchedEvent {
            event_id: self.event_id.to_string(),
            event_type: names.text(self.event_type),
            tick: self.tick,
            actor_id: names.opt_text(self.actor),
            subject_ids: names.texts(&self.subjects),
            payload: self.payload.clone(),
            sequence: self.sequence,
        }
    }
}

/// What the conditions of a graph can tell of an event (spec 9.3; addendum 10): its type, actor and subjects, and
/// the values of the payload fields they read and of those that name whom the event is about. Two events with the
/// same signature satisfy the same conditions that do not consume.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Signature {
    pub event_type: Label,
    pub actor: Label,
    pub subjects: Vec<Label>,
    pub fields: Vec<(Label, Cell)>,
}

impl Signature {
    /// The signature in the text a record of a paged run is kept under: the same text on every revision of the
    /// engine.
    pub fn to_text(&self, names: &Names) -> String {
        let fields: BTreeMap<Text, Value> = self.fields.iter().map(|(key, cell)| (names.name(*key).into(), cell_value(cell, names))).collect();
        nexus::json::encode(&Value::List(vec![
            names.name(self.event_type).into(),
            self.actor.some().map_or(Value::Null, |a| names.name(a).into()),
            Value::List(self.subjects.iter().map(|s| names.name(*s).into()).collect()),
            Value::Map(fields.into()),
        ]))
    }
}

/// Events of one kind left in the world's journal ([`PagedRun`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PagedRow {
    /// The kind, as the record names it.
    pub key: Text,
    pub signature: Signature,
    pub next: MatchedRow,
    pub count: u64,
    pub last_sequence: u64,
}

/// One graph instance (spec 7.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InstanceRow {
    ordinal: u32,
    pub id: Label,
    pub graph: Label,
    /// The row of the instance's graph in the compiled content; [`NO_GRAPH`] when the content has none.
    pub graph_row: u32,
    pub status: InstanceStatus,
    pub context: LabelMap<Cell>,
    /// What an instance-scoped event condition is about: the instance itself and the entities its context names.
    /// Fixed from the instance's creation (spec 11.1 step 1).
    pub targets: Vec<Label>,
    /// The labels of the payload field names that say whom an event is about.
    pub mention_keys: [Label; 4],
    pub bindings: LabelMap<BindingRow>,
    pub arc_bindings: LabelMap<LabelMap<BindingRow>>,
    /// In the order of the text of their ids.
    pub occurrences: Vec<OccurrenceRow>,
    in_flight: usize,
    /// In the order of the text of their ids.
    pub obligations: Vec<ObligationRow>,
    /// In the order of the text of their ids.
    pub assertions: Vec<AssertionRow>,
    pub disclosures: Vec<DisclosureRow>,
    pub gates: LabelSet,
    pub urgency: LabelMap<i64>,
    pub node_selected: LabelMap<u32>,
    pub node_terminal: LabelMap<u32>,
    pub node_last_tick: LabelMap<Tick>,
    /// The same three by repeat key (spec 12.1).
    pub repeat_selected: LabelMap<u32>,
    pub repeat_terminal: LabelMap<u32>,
    pub repeat_last_tick: LabelMap<Tick>,
    pub seen_events: LabelSet,
    pub event_last_tick: LabelMap<Tick>,
    pub matched: Vec<MatchedRow>,
    /// In the order of the text of their keys.
    pub paged: Vec<PagedRow>,
    pub processed_edge_keys: LabelSet,
    pub node_suspensions: LabelMap<LabelSet>,
    pub consumed: LabelMap<BTreeSet<Text>>,
    pub terminal_outcome: Label,
    pub blocked_milestones: LabelSet,
    pub created_tick: Tick,
    pub eligible_since: LabelMap<Tick>,
    /// Derived from `matched`: the ids of the events recorded, and the kinds the instance has a record of.
    pub kept_ids: BTreeSet<Text>,
    pub kept_kinds: KeySet<Signature>,
}

fn bound_from(map: &BTreeMap<String, Vec<String>>, names: &mut Names) -> Bound {
    map.iter().map(|(role, ents)| (names.intern(role), names.intern_all(ents))).collect()
}

pub(crate) fn bound_to(bound: &Bound, names: &Names) -> BTreeMap<String, Vec<String>> {
    bound.iter().map(|(role, ents)| (names.text(role), names.texts(ents))).collect()
}

fn set_from<'a>(items: impl IntoIterator<Item = &'a String>, names: &mut Names) -> LabelSet {
    items.into_iter().map(|s| names.intern(s)).collect()
}

fn set_to(set: &LabelSet, names: &Names) -> BTreeSet<String> {
    set.iter().map(|l| names.text(l)).collect()
}

fn map_from<T: Copy>(map: &BTreeMap<String, T>, names: &mut Names) -> LabelMap<T> {
    map.iter().map(|(k, v)| (names.intern(k), *v)).collect()
}

fn map_to<T: Copy>(map: &LabelMap<T>, names: &Names) -> BTreeMap<String, T> {
    map.iter().map(|(k, v)| (names.text(k), *v)).collect()
}

fn opt_label(text: &Option<String>, names: &mut Names) -> Label {
    text.as_deref().map_or(Label::NONE, |t| names.intern(t))
}

impl BindingRow {
    fn from_text(b: &BindingRecord, names: &mut Names) -> BindingRow {
        BindingRow {
            role: names.intern(&b.role_id),
            entities: names.intern_all(&b.entities),
            history: b.replacement_history.iter().map(|(old, new, cause, tick)| (names.intern_all(old), names.intern_all(new), cause.as_str().into(), *tick)).collect(),
        }
    }

    fn to_text(&self, names: &Names) -> BindingRecord {
        BindingRecord {
            role_id: names.text(self.role),
            entities: names.texts(&self.entities),
            replacement_history: self.history.iter().map(|(old, new, cause, tick)| (names.texts(old), names.texts(new), cause.to_string(), *tick)).collect(),
        }
    }
}

impl OccurrenceRow {
    pub fn from_text(o: &Occurrence, names: &mut Names) -> OccurrenceRow {
        OccurrenceRow {
            id: OccurrenceId::parse(&o.occurrence_id),
            number: crate::domain::id_number(&o.occurrence_id),
            instance: names.intern(&o.instance_id),
            node: names.intern(&o.node_id),
            status: o.status,
            bindings: bound_from(&o.bindings, names),
            selected_tick: o.selected_tick,
            deadline_tick: o.deadline_tick,
            outcome: opt_label(&o.outcome_id, names),
            exclusion_keys: names.intern_all(&o.exclusion_keys),
            requests: o.request_ids.iter().map(|id| RequestId::parse(id)).collect(),
            suspension_tokens: set_from(&o.suspension_tokens, names),
            visibility: names.intern(&o.visibility_policy),
            repeat_key: names.intern(&o.repeat_key),
        }
    }

    pub fn to_text(&self, names: &Names) -> Occurrence {
        Occurrence {
            occurrence_id: self.id.text(),
            instance_id: names.text(self.instance),
            node_id: names.text(self.node),
            status: self.status,
            bindings: bound_to(&self.bindings, names),
            selected_tick: self.selected_tick,
            deadline_tick: self.deadline_tick,
            outcome_id: names.opt_text(self.outcome),
            exclusion_keys: names.texts(&self.exclusion_keys),
            request_ids: self.requests.iter().map(RequestId::text).collect(),
            suspension_tokens: set_to(&self.suspension_tokens, names),
            visibility_policy: names.text(self.visibility),
            repeat_key: names.text(self.repeat_key),
        }
    }

    /// Ended with an outcome: what a dependency edge counts as achieved (spec 10).
    pub fn has_outcome(&self) -> bool {
        self.status.is_terminal() && self.outcome.is_some()
    }
}

impl ObligationRow {
    fn from_text(o: &ObligationRecord, names: &mut Names) -> ObligationRow {
        ObligationRow {
            id: ObligationId::parse(&o.obligation_id),
            def: names.intern(&o.definition_id),
            instance: names.intern(&o.instance_id),
            opening_occurrence: OccurrenceId::parse(&o.opening_occurrence_id),
            opening_event_id: o.opening_event_id.as_deref().map(Text::from),
            relevant_bindings: bound_from(&o.relevant_bindings, names),
            status: o.status,
            disposition: opt_label(&o.disposition, names),
            created_tick: o.created_tick,
            deadline_tick: o.deadline_tick,
            deadline_expired_tick: o.deadline_expired_tick,
            closure_required: o.closure_required,
            applied_escalations: set_from(&o.applied_escalations, names),
            priority: o.priority,
        }
    }

    fn to_text(&self, names: &Names) -> ObligationRecord {
        ObligationRecord {
            obligation_id: self.id.text(),
            definition_id: names.text(self.def),
            instance_id: names.text(self.instance),
            opening_occurrence_id: self.opening_occurrence.text(),
            opening_event_id: self.opening_event_id.as_ref().map(Text::to_string),
            relevant_bindings: bound_to(&self.relevant_bindings, names),
            status: self.status,
            disposition: names.opt_text(self.disposition),
            created_tick: self.created_tick,
            deadline_tick: self.deadline_tick,
            deadline_expired_tick: self.deadline_expired_tick,
            closure_required: self.closure_required,
            applied_escalations: set_to(&self.applied_escalations, names),
            priority: self.priority,
        }
    }
}

impl AssertionRow {
    fn from_text(a: &AssertionRecord, names: &mut Names) -> AssertionRow {
        AssertionRow {
            id: AssertionId::parse(&a.assertion_id),
            proposition: names.intern(&a.proposition),
            perspective: names.intern(&a.perspective),
            kind: a.kind,
            supporting_refs: a.supporting_refs.iter().map(|r| r.as_str().into()).collect(),
            creation_event_id: a.creation_event_id.as_deref().map(Text::from),
            active: a.active,
            created_tick: a.created_tick,
            supersedes: a.supersedes.as_deref().map(AssertionId::parse),
        }
    }

    fn to_text(&self, names: &Names) -> AssertionRecord {
        AssertionRecord {
            assertion_id: self.id.text(),
            proposition: names.text(self.proposition),
            perspective: names.text(self.perspective),
            kind: self.kind,
            supporting_refs: self.supporting_refs.iter().map(Text::to_string).collect(),
            creation_event_id: self.creation_event_id.as_ref().map(Text::to_string),
            active: self.active,
            created_tick: self.created_tick,
            supersedes: self.supersedes.as_ref().map(AssertionId::text),
        }
    }
}

impl DisclosureRow {
    fn from_text(d: &DisclosureRecord, names: &mut Names) -> DisclosureRow {
        DisclosureRow {
            id: DisclosureId::parse(&d.disclosure_id),
            audience: names.intern(&d.audience_id),
            content_ref: names.intern(&d.content_ref),
            request: RequestId::parse(&d.request_id),
            acknowledged: d.acknowledged,
            ack_tick: d.ack_tick,
            permitted_facts: names.intern_all(&d.permitted_facts),
            perspective: opt_label(&d.perspective, names),
            ack_payload: d.ack_payload.clone(),
        }
    }

    fn to_text(&self, names: &Names) -> DisclosureRecord {
        DisclosureRecord {
            disclosure_id: self.id.text(),
            audience_id: names.text(self.audience),
            content_ref: names.text(self.content_ref),
            request_id: self.request.text(),
            acknowledged: self.acknowledged,
            ack_tick: self.ack_tick,
            permitted_facts: names.texts(&self.permitted_facts),
            perspective: names.opt_text(self.perspective),
            ack_payload: self.ack_payload.clone(),
        }
    }
}

impl InstanceRow {
    /// A new running instance of the graph `graph` with `context` (spec 7.2).
    pub fn new(id: Label, graph: Label, context: &BTreeMap<Text, Value>, names: &mut Names, compiled: &Compiled) -> InstanceRow {
        let context: LabelMap<Cell> = context.iter().map(|(key, value)| (names.intern(key), named_cell(value, names))).collect();
        let mut row = InstanceRow {
            ordinal: u32::MAX,
            id,
            graph,
            graph_row: compiled.graph_row(graph),
            status: InstanceStatus::Running,
            context,
            targets: Vec::new(),
            mention_keys: compiled.mention_keys,
            bindings: LabelMap::new(),
            arc_bindings: LabelMap::new(),
            occurrences: Vec::new(),
            in_flight: 0,
            obligations: Vec::new(),
            assertions: Vec::new(),
            disclosures: Vec::new(),
            gates: LabelSet::default(),
            urgency: LabelMap::new(),
            node_selected: LabelMap::new(),
            node_terminal: LabelMap::new(),
            node_last_tick: LabelMap::new(),
            repeat_selected: LabelMap::new(),
            repeat_terminal: LabelMap::new(),
            repeat_last_tick: LabelMap::new(),
            seen_events: LabelSet::default(),
            event_last_tick: LabelMap::new(),
            matched: Vec::new(),
            paged: Vec::new(),
            processed_edge_keys: LabelSet::default(),
            node_suspensions: LabelMap::new(),
            consumed: LabelMap::new(),
            terminal_outcome: Label::NONE,
            blocked_milestones: LabelSet::default(),
            created_tick: 0,
            eligible_since: LabelMap::new(),
            kept_ids: BTreeSet::new(),
            kept_kinds: KeySet::default(),
        };
        row.derive(names, compiled);
        row
    }

    /// Makes again what the row holds only because it can be worked out from the rest.
    fn derive(&mut self, names: &Names, compiled: &Compiled) {
        // The targets in the order the record gives them: the instance, then its context's texts by the order of
        // their keys.
        let mut by_key: Vec<(Label, Label)> = self.context.iter().filter_map(|(key, cell)| cell.as_label().map(|entity| (key, entity))).collect();
        by_key.sort_by(|a, b| names.cmp(a.0, b.0));
        self.targets = std::iter::once(self.id).chain(by_key.into_iter().map(|(_, entity)| entity)).collect();
        self.kept_ids = self.matched.iter().map(|m| m.event_id.clone()).collect();
        self.kept_kinds = match compiled.graph(self.graph_row) {
            Some(graph) => self.matched.iter().map(|m| graph.subs.signature_of_row(m, &self.mention_keys)).collect(),
            None => KeySet::default(),
        };
    }

    pub fn from_text(inst: &GraphInstance, names: &mut Names, compiled: &Compiled) -> InstanceRow {
        let graph = names.intern(&inst.graph_id);
        let graph_row = compiled.graph_row(graph);
        let matched: Vec<MatchedRow> = inst.matched_events.iter().map(|m| MatchedRow::from_text(m, names, compiled)).collect();
        let paged = inst
            .paged_events
            .iter()
            .map(|(key, run)| {
                let next = MatchedRow::from_text(&run.next, names, compiled);
                let signature = match compiled.graph(graph_row) {
                    Some(g) => g.subs.signature_of_row(&next, &compiled.mention_keys),
                    None => Signature { event_type: next.event_type, actor: next.actor, subjects: next.subjects.clone(), fields: Vec::new() },
                };
                PagedRow { key: key.as_str().into(), signature, next, count: run.count, last_sequence: run.last_sequence }
            })
            .collect();
        let mut in_flight = 0;
        let occurrences = inst.occurrences.values().map(|o| {
            in_flight += usize::from(!o.status.is_terminal());
            OccurrenceRow::from_text(o, names)
        }).collect();
        let mut row = InstanceRow {
            ordinal: u32::MAX,
            id: names.intern(&inst.instance_id),
            graph,
            graph_row,
            status: inst.status,
            context: inst.context.iter().map(|(key, value)| (names.intern(key), named_cell(value, names))).collect(),
            targets: Vec::new(),
            mention_keys: compiled.mention_keys,
            bindings: inst.bindings.iter().map(|(role, b)| (names.intern(role), BindingRow::from_text(b, names))).collect(),
            arc_bindings: inst
                .arc_bindings
                .iter()
                .map(|(arc, roles)| (names.intern(arc), roles.iter().map(|(role, b)| (names.intern(role), BindingRow::from_text(b, names))).collect()))
                .collect(),
            occurrences,
            in_flight,
            obligations: inst.obligations.values().map(|o| ObligationRow::from_text(o, names)).collect(),
            assertions: inst.assertions.values().map(|a| AssertionRow::from_text(a, names)).collect(),
            disclosures: inst.disclosures.iter().map(|d| DisclosureRow::from_text(d, names)).collect(),
            gates: set_from(&inst.active_gates, names),
            urgency: map_from(&inst.urgency_adjustments, names),
            node_selected: map_from(&inst.node_selected_counts, names),
            node_terminal: map_from(&inst.node_terminal_counts, names),
            node_last_tick: map_from(&inst.node_last_tick, names),
            repeat_selected: map_from(&inst.repeat_selected_counts, names),
            repeat_terminal: map_from(&inst.repeat_terminal_counts, names),
            repeat_last_tick: map_from(&inst.repeat_last_tick, names),
            seen_events: set_from(&inst.seen_event_types, names),
            event_last_tick: map_from(&inst.event_last_tick, names),
            matched,
            paged,
            processed_edge_keys: set_from(&inst.processed_edge_keys, names),
            node_suspensions: inst.node_suspensions.iter().map(|(node, tokens)| (names.intern(node), set_from(tokens, names))).collect(),
            consumed: inst.consumed_events.iter().map(|(scope, ids)| (names.intern(scope), ids.iter().map(|id| Text::from(id.as_str())).collect())).collect(),
            terminal_outcome: opt_label(&inst.terminal_outcome, names),
            blocked_milestones: set_from(&inst.blocked_milestones, names),
            created_tick: inst.created_tick,
            eligible_since: map_from(&inst.eligible_since, names),
            kept_ids: BTreeSet::new(),
            kept_kinds: KeySet::default(),
        };
        // A record keyed by another id than its own is the record of its own id.
        if inst.occurrences.iter().any(|(key, r)| key != &r.occurrence_id) {
            row.occurrences.sort_by_cached_key(|r| r.id.text());
        }
        if inst.obligations.iter().any(|(key, r)| key != &r.obligation_id) {
            row.obligations.sort_by_cached_key(|r| r.id.text());
        }
        if inst.assertions.iter().any(|(id, a)| id != &a.assertion_id) {
            row.assertions.sort_by_cached_key(|a| a.id.text());
        }
        row.derive(names, compiled);
        row
    }

    pub fn saw(&self, event: Label, names: &Names) -> bool {
        names.seen_through.get(&event).is_some_and(|end| self.ordinal < *end)
            || self.seen_events.contains(event)
    }

    pub fn to_text(&self, names: &Names) -> GraphInstance {
        GraphInstance {
            instance_id: names.text(self.id),
            graph_id: names.text(self.graph),
            status: self.status,
            context: self.context.iter().map(|(key, cell)| (names.name(key).into(), cell_value(cell, names))).collect(),
            bindings: self.bindings.iter().map(|(role, b)| (names.text(role), b.to_text(names))).collect(),
            arc_bindings: self.arc_bindings.iter().map(|(arc, roles)| (names.text(arc), roles.iter().map(|(role, b)| (names.text(role), b.to_text(names))).collect())).collect(),
            occurrences: self.occurrences.iter().map(|o| { let record = o.to_text(names); (record.occurrence_id.clone(), record) }).collect(),
            obligations: self.obligations.iter().map(|o| { let record = o.to_text(names); (record.obligation_id.clone(), record) }).collect(),
            assertions: self.assertions.iter().map(|a| { let record = a.to_text(names); (record.assertion_id.clone(), record) }).collect(),
            disclosures: self.disclosures.iter().map(|d| d.to_text(names)).collect(),
            active_gates: set_to(&self.gates, names),
            urgency_adjustments: map_to(&self.urgency, names),
            node_selected_counts: map_to(&self.node_selected, names),
            node_terminal_counts: map_to(&self.node_terminal, names),
            node_last_tick: map_to(&self.node_last_tick, names),
            repeat_selected_counts: map_to(&self.repeat_selected, names),
            repeat_terminal_counts: map_to(&self.repeat_terminal, names),
            repeat_last_tick: map_to(&self.repeat_last_tick, names),
            seen_event_types: {
                let mut types = set_to(&self.seen_events, names);
                for (&kind, &end) in names.seen_through.iter() {
                    if self.ordinal < end { types.insert(names.text(kind)); }
                }
                types
            },
            event_last_tick: map_to(&self.event_last_tick, names),
            matched_events: self.matched.iter().map(|m| m.to_text(names)).collect(),
            paged_events: self.paged.iter().map(|run| (run.key.to_string(), PagedRun { next: run.next.to_text(names), count: run.count, last_sequence: run.last_sequence })).collect(),
            processed_edge_keys: set_to(&self.processed_edge_keys, names),
            node_suspensions: self.node_suspensions.iter().map(|(node, tokens)| (names.text(node), set_to(tokens, names))).collect(),
            consumed_events: self.consumed.iter().map(|(scope, ids)| (names.text(scope), ids.iter().map(Text::to_string).collect())).collect(),
            terminal_outcome: names.opt_text(self.terminal_outcome),
            blocked_milestones: set_to(&self.blocked_milestones, names),
            created_tick: self.created_tick,
            eligible_since: map_to(&self.eligible_since, names),
        }
    }

    /// The instance's binding of `role` in the scope the role declares, for a node in `arc`.
    pub fn scoped_binding(&self, scope: crate::schema::BindingScope, arc: Label, role: Label) -> Option<&BindingRow> {
        match scope {
            crate::schema::BindingScope::Instance => self.bindings.get(role),
            crate::schema::BindingScope::Arc => self.arc_bindings.get(arc).and_then(|roles| roles.get(role)),
            crate::schema::BindingScope::Occurrence => None,
        }
    }

    pub fn occurrence_index(&self, id: &str) -> Option<usize> {
        self.occurrences.binary_search_by(|o| o.id.cmp_text(id)).ok()
    }

    pub fn is_running(&self) -> bool {
        self.status == InstanceStatus::Running
    }
}

/// One instance in the table: its row, and the text record a procedure not yet moved onto rows is working on.
#[derive(Clone, Debug)]
struct Entry {
    row: InstanceRow,
    /// The text record of the row, made when first asked for.
    text: OnceLock<Box<GraphInstance>>,
    /// The record was handed out to be written: the row is made again from it before the row is read.
    written: bool,
}

// Cloning a rollback snapshot takes one reference. The first write touches
// the page directory and one short run of handles instead of every instance.
const INSTANCES_PER_PAGE: usize = 32;
type InstancePage = Arc<Vec<Arc<Entry>>>;

#[derive(Clone, Debug, Default)]
struct InstancePages {
    pages: Arc<Vec<InstancePage>>,
    len: usize,
}

impl InstancePages {
    fn len(&self) -> usize { self.len }

    fn push(&mut self, entry: Arc<Entry>) {
        let pages = Arc::make_mut(&mut self.pages);
        if self.len % INSTANCES_PER_PAGE == 0 {
            pages.push(Arc::new(Vec::with_capacity(INSTANCES_PER_PAGE)));
        }
        Arc::make_mut(pages.last_mut().unwrap()).push(entry);
        self.len += 1;
    }

    fn iter(&self) -> impl Iterator<Item = &Arc<Entry>> {
        self.pages.iter().flat_map(|page| page.iter())
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut Arc<Entry>> {
        Arc::make_mut(&mut self.pages).iter_mut().flat_map(|page| Arc::make_mut(page).iter_mut())
    }
}

impl std::ops::Index<usize> for InstancePages {
    type Output = Arc<Entry>;

    fn index(&self, at: usize) -> &Self::Output {
        &self.pages[at / INSTANCES_PER_PAGE][at % INSTANCES_PER_PAGE]
    }
}

impl std::ops::IndexMut<usize> for InstancePages {
    fn index_mut(&mut self, at: usize) -> &mut Self::Output {
        let page = &mut Arc::make_mut(&mut self.pages)[at / INSTANCES_PER_PAGE];
        &mut Arc::make_mut(page)[at % INSTANCES_PER_PAGE]
    }
}

/// The entry in row `at`, to be written: its own, whatever copy of the table shared it.
fn slot(entries: &mut InstancePages, at: u32) -> &mut Entry {
    Arc::make_mut(&mut entries[at as usize])
}

/// The entry in row `at` with no text record, for its row to be written: the record, if one was made, would no
/// longer say what the row does.
fn fresh(entries: &mut InstancePages, at: u32) -> &mut Entry {
    let entry = &mut entries[at as usize];
    if Arc::get_mut(entry).is_none() {
        *entry = Arc::new(Entry { row: entry.row.clone(), text: OnceLock::new(), written: false });
    }
    let entry = Arc::get_mut(entry).expect("the entry is the table's own");
    entry.text = OnceLock::new();
    entry
}

// Public projections are local to this version of the table. A global
// delivery can invalidate them without detaching any instance. Only pages
// requested by a reader are allocated.
type Projection = OnceLock<Box<GraphInstance>>;
type ViewPage = OnceLock<Box<[Projection; 64]>>;
#[derive(Debug, Default)]
struct Views(OnceLock<Vec<ViewPage>>);

impl Clone for Views {
    fn clone(&self) -> Self { Self::default() }
}

impl Views {
    fn get(&self, at: u32, count: usize) -> &Projection {
        let pages = self.0.get_or_init(|| (0..count.div_ceil(64)).map(|_| OnceLock::new()).collect());
        &pages[at as usize / 64].get_or_init(|| Box::new(std::array::from_fn(|_| OnceLock::new())))[at as usize % 64]
    }

    fn take(&mut self, at: u32) -> Option<Box<GraphInstance>> {
        self.0.get_mut()?[at as usize / 64].get_mut()?[at as usize % 64].take()
    }
}

/// The table of graph instances. Rows are numbered in the order the instances were made; a row is never removed or
/// renumbered while the domain lives.
#[derive(Clone, Debug, Default)]
pub struct InstanceTable {
    pub(crate) names: Names,
    pub(crate) compiled: Arc<Compiled>,
    // Updated at the row write boundary, including replacement and restore.
    live: usize,
    in_flight: usize,
    /// A copy of the table shares every row with it until one of them writes the row (an epoch that may be taken
    /// back, spec 20, keeps a copy: it costs what the epoch writes).
    entries: InstancePages,
    views: Views,
    by_label: Arc<KeyMap<Label, u32>>,
    /// The instances by the text of their ids: canonical order (spec 6), and the way in for an id given as text.
    by_text: Arc<BTreeMap<String, u32>>,
    /// The rows whose record was handed out to be written.
    written: Vec<u32>,
    /// Graph row -> the rows of the graph's instances, in row order.
    members: Arc<Vec<Vec<u32>>>,
    /// The rows written since they were last taken ([`Self::take_changed`]): what a watcher of an instance's own
    /// state is woken by.
    /// Kept twice over, for two watchers that each take the rows in their own time: the epoch's housekeeping
    /// ([`HOUSEKEEPING`]) and the list of what was left unselected ([`LISTING`]).
    changed: [Vec<u32>; 2],
    changed_marks: [Vec<u64>; 2],
}

/// The watchers of written rows ([`InstanceTable::take_changed`]).
pub(crate) const HOUSEKEEPING: usize = 0;
pub(crate) const LISTING: usize = 1;

/// A row as it was when it was asked for.
pub(crate) struct RowRef(Arc<Entry>);

impl std::ops::Deref for RowRef {
    type Target = InstanceRow;

    fn deref(&self) -> &InstanceRow {
        &self.0.row
    }
}

/// The rows of a table, to read.
#[derive(Clone, Copy)]
pub(crate) struct Rows<'a> {
    entries: &'a InstancePages,
    members: &'a [Vec<u32>],
}

impl<'a> Rows<'a> {
    pub fn row(&self, at: u32) -> &'a InstanceRow {
        &self.entries[at as usize].row
    }

    /// The instances of the graph in row `graph_row`.
    pub fn of_graph(&self, graph_row: u32) -> impl Iterator<Item = &'a InstanceRow> + 'a {
        let entries = self.entries;
        self.members.get(graph_row as usize).map_or(&[][..], |rows| rows).iter().map(move |at| &entries[*at as usize].row)
    }
}

impl InstanceTable {
    pub(crate) fn new(mut names: Names, compiled: Arc<Compiled>) -> InstanceTable {
        // Restore loads previous sightings from each checkpoint row.
        names.seen_through = Default::default();
        InstanceTable { names, compiled, live: 0, in_flight: 0, entries: InstancePages::default(), views: Views::default(), by_label: Arc::default(), by_text: Arc::default(), written: Vec::new(), members: Arc::default(), changed: Default::default(), changed_marks: Default::default() }
    }

    pub fn len(&self) -> usize {
        self.by_text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_text.is_empty()
    }

    pub fn contains_key(&self, id: &str) -> bool {
        self.by_text.contains_key(id)
    }

    /// The ids of the instances, in canonical order.
    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &String> {
        self.by_text.keys()
    }

    fn record(&self, row: u32) -> &GraphInstance {
        let entry = &self.entries[row as usize];
        if entry.written {
            return entry.text.get().expect("pending edit");
        }
        self.views.get(row, self.entries.len()).get_or_init(|| Box::new(entry.row.to_text(&self.names)))
    }

    /// The record of an instance: the edge form of its row.
    pub fn get(&self, id: &str) -> Option<&GraphInstance> {
        self.by_text.get(id).map(|row| self.record(*row))
    }

    /// The record of an instance, to be written: the row is made again from it when rows are next read.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut GraphInstance> {
        let row = *self.by_text.get(id)?;
        Some(self.record_mut(row))
    }

    pub(crate) fn record_mut(&mut self, row: u32) -> &mut GraphInstance {
        self.mark_changed(row);
        let entry = slot(&mut self.entries, row);
        if !entry.written {
            let record = self.views.take(row).unwrap_or_else(|| Box::new(entry.row.to_text(&self.names)));
            entry.text = OnceLock::from(record);
            entry.written = true;
            self.written.push(row);
        }
        entry.text.get_mut().expect("the record was just made")
    }

    /// The records, in canonical order.
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &GraphInstance> {
        self.by_text.values().map(|row| self.record(*row))
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&String, &GraphInstance)> {
        self.by_text.iter().map(|(id, row)| (id, self.record(*row)))
    }

    /// Every record, to be written.
    pub fn values_mut(&mut self) -> std::vec::IntoIter<&mut GraphInstance> {
        let rows: Vec<u32> = self.by_text.values().copied().collect();
        for row in &rows {
            self.record_mut(*row);
        }
        let mut by_row: BTreeMap<u32, &mut GraphInstance> = self.entries
            .iter_mut()
            .enumerate()
            .filter_map(|(row, entry)| Arc::get_mut(entry).and_then(|e| e.text.get_mut()).map(|text| (row as u32, &mut **text)))
            .collect();
        rows.iter().filter_map(|row| by_row.remove(row)).collect::<Vec<_>>().into_iter()
    }

    /// Takes a record in as a new instance, or in place of the one it names (a restore; spec 27.3).
    pub fn insert(&mut self, id: String, inst: GraphInstance) {
        let row = InstanceRow::from_text(&inst, &mut self.names, &self.compiled);
        self.put(id, row);
    }

    pub(crate) fn put(&mut self, id: String, mut row: InstanceRow) -> u32 {
        row.ordinal = self.by_text.get(&id).copied().unwrap_or(self.entries.len() as u32);
        if let Some(pages) = self.views.0.get_mut() {
            if pages.len() <= row.ordinal as usize / 64 {
                pages.push(OnceLock::new());
            } else {
                self.views.take(row.ordinal);
            }
        }
        self.live += usize::from(!row.status.is_terminal());
        self.in_flight += row.in_flight;
        let entry = Arc::new(Entry { row, text: OnceLock::new(), written: false });
        let at = match self.by_text.get(&id) {
            Some(at) => {
                let at = *at;
                let old = &self.entries[at as usize].row;
                self.live -= usize::from(!old.status.is_terminal());
                self.in_flight -= old.in_flight;
                let (old_id, old_graph) = (old.id, old.graph_row);
                Arc::make_mut(&mut self.by_label).remove(&old_id);
                if let Some(rows) = Arc::make_mut(&mut self.members).get_mut(old_graph as usize) {
                    rows.retain(|r| *r != at);
                }
                Arc::make_mut(&mut self.by_label).insert(entry.row.id, at);
                self.entries[at as usize] = entry;
                at
            }
            None => {
                let at = self.entries.len() as u32;
                Arc::make_mut(&mut self.by_label).insert(entry.row.id, at);
                Arc::make_mut(&mut self.by_text).insert(id, at);
                self.entries.push(entry);
                at
            }
        };
        let graph_row = self.entries[at as usize].row.graph_row;
        if graph_row != NO_GRAPH {
            let members = Arc::make_mut(&mut self.members);
            if members.len() <= graph_row as usize {
                members.resize(graph_row as usize + 1, Vec::new());
            }
            let rows = &mut members[graph_row as usize];
            if let Err(i) = rows.binary_search(&at) {
                rows.insert(i, at);
            }
        }
        self.mark_changed(at);
        at
    }

    fn mark_changed(&mut self, at: u32) {
        for (marks, changed) in self.changed_marks.iter_mut().zip(&mut self.changed) {
            let word = at as usize / 64;
            let bit = 1u64 << (at % 64);
            if marks.len() <= word {
                marks.resize(word + 1, 0);
            }
            if marks[word] & bit == 0 {
                marks[word] |= bit;
                changed.push(at);
            }
        }
    }

    /// Wakes the watchers of the instance's state though its row was not written: something its housekeeping reads
    /// beside the row has changed (a request of its has a result).
    pub(crate) fn wake(&mut self, at: u32) {
        self.mark_changed(at);
    }

    /// Wakes the watchers of every instance: the table was restored, or everything is to be looked at again.
    pub(crate) fn wake_all(&mut self) {
        for at in 0..self.entries.len() as u32 {
            self.mark_changed(at);
        }
    }

    /// The rows written since `watcher` last asked, in no order; they are no longer marked for it.
    pub(crate) fn take_changed(&mut self, watcher: usize) -> Vec<u32> {
        for at in &self.changed[watcher] {
            self.changed_marks[watcher][*at as usize / 64] &= !(1u64 << (*at % 64));
        }
        std::mem::take(&mut self.changed[watcher])
    }

    /// The rows to read, and the names to write: for an evaluation that reads rows and makes labels for what it
    /// chooses.
    pub(crate) fn split(&mut self) -> (Rows<'_>, &mut Names) {
        self.sync();
        (Rows { entries: &self.entries, members: &self.members }, &mut self.names)
    }

    pub(crate) fn view(&self) -> Rows<'_> {
        debug_assert!(self.written.is_empty(), "rows are read while a record is out for writing");
        Rows { entries: &self.entries, members: &self.members }
    }

    /// The row numbered `at`, to be written, and the names: as [`Self::row_mut`].
    pub(crate) fn row_and_names(&mut self, at: u32) -> (&mut InstanceRow, &Names) {
        if self.entries[at as usize].written {
            self.sync();
        }
        self.mark_changed(at);
        self.views.take(at);
        (&mut fresh(&mut self.entries, at).row, &self.names)
    }

    /// Makes each row whose record was written again from its record. After it, rows may be read.
    pub(crate) fn sync(&mut self) {
        if self.written.is_empty() {
            return;
        }
        let count = self.entries.len();
        for at in std::mem::take(&mut self.written) {
            let entry = slot(&mut self.entries, at);
            entry.written = false;
            if let Some(text) = entry.text.take() {
                let old = entry.row.id;
                let mut next = InstanceRow::from_text(&text, &mut self.names, &self.compiled);
                next.ordinal = at;
                let _ = self.views.get(at, count).set(text);
                self.live = self.live - usize::from(!entry.row.status.is_terminal()) + usize::from(!next.status.is_terminal());
                self.in_flight = self.in_flight - entry.row.in_flight + next.in_flight;
                entry.row = next;
                if entry.row.id != old {
                    let by_label = Arc::make_mut(&mut self.by_label);
                    by_label.remove(&old);
                    by_label.insert(entry.row.id, at);
                }
            }
        }
    }

    pub(crate) fn counts(&mut self) -> (usize, usize) {
        self.sync();
        (self.live, self.in_flight)
    }

    pub(crate) fn set_status(&mut self, at: u32, status: InstanceStatus) {
        let row = self.row_mut(at);
        let was_live = !row.status.is_terminal();
        row.status = status;
        self.live = self.live - usize::from(was_live) + usize::from(!status.is_terminal());
    }

    pub(crate) fn row_of(&self, id: Label) -> Option<u32> {
        self.by_label.get(&id).copied()
    }

    pub(crate) fn row_of_text(&self, id: &str) -> Option<u32> {
        self.by_text.get(id).copied()
    }

    /// The row numbered `at`. Its record must not be out for writing ([`Self::sync`]).
    pub(crate) fn row(&self, at: u32) -> &InstanceRow {
        let entry = &self.entries[at as usize];
        debug_assert!(!entry.written, "a row is read while its record is out for writing");
        &entry.row
    }

    /// The row numbered `at`, to be written. Its record, if one was made, no longer says what the row does and is
    /// dropped.
    pub(crate) fn row_mut(&mut self, at: u32) -> &mut InstanceRow {
        if self.entries[at as usize].written {
            self.sync();
        }
        self.mark_changed(at);
        self.views.take(at);
        &mut fresh(&mut self.entries, at).row
    }

    /// Every row, in the order the instances were made.
    pub(crate) fn rows(&self) -> impl Iterator<Item = (u32, &InstanceRow)> {
        self.entries.iter().enumerate().map(|(at, entry)| {
            debug_assert!(!entry.written, "rows are read while a record is out for writing");
            (at as u32, &entry.row)
        })
    }

    pub(crate) fn row_count(&self) -> u32 {
        self.entries.len() as u32
    }

    /// The row numbers in the canonical order of the instances' ids.
    pub(crate) fn rows_in_order(&self) -> impl Iterator<Item = u32> + '_ {
        self.by_text.values().copied()
    }

    /// The row numbered `at` as it is now, kept whatever is written to the table after.
    pub(crate) fn shared(&self, at: u32) -> RowRef {
        debug_assert!(!self.entries[at as usize].written, "a row is read while its record is out for writing");
        RowRef(self.entries[at as usize].clone())
    }

    /// The row of the graph of the instance in row `at`.
    pub(crate) fn graph_row_of(&self, at: u32) -> u32 {
        self.entries[at as usize].row.graph_row
    }

    /// The text of the id of the instance in row `at`.
    pub(crate) fn id_text(&self, at: u32) -> &str {
        self.names.name(self.entries[at as usize].row.id)
    }

    /// Every extant instance sees the type, even if its graph watches no
    /// matching payload. Only routing subscribers need a write or a wakeup.
    pub(crate) fn broadcast(&mut self, events: impl Iterator<Item = Label>) {
        let end = self.row_count();
        let mut changed = false;
        for event in events {
            if self.names.seen_through.get(&event).copied().unwrap_or(0) < end {
                Arc::make_mut(&mut self.names.seen_through).insert(event, end);
                changed = true;
            }
        }
        if changed { self.views = Views::default(); }
    }
}

impl std::ops::Index<&str> for InstanceTable {
    type Output = GraphInstance;

    fn index(&self, id: &str) -> &GraphInstance {
        self.get(id).unwrap_or_else(|| panic!("no instance {id}"))
    }
}

impl std::ops::Index<&String> for InstanceTable {
    type Output = GraphInstance;

    fn index(&self, id: &String) -> &GraphInstance {
        &self[id.as_str()]
    }
}

impl<'a> IntoIterator for &'a InstanceTable {
    type Item = (&'a String, &'a GraphInstance);
    type IntoIter = Box<dyn DoubleEndedIterator<Item = (&'a String, &'a GraphInstance)> + 'a>;

    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

impl PartialEq for InstanceTable {
    /// Two tables hold the same instances when their records are the same, whatever numbers their rows have.
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl Eq for InstanceTable {}

/// The numeric part of an allocated request is its row. External ids
/// have their own index at the opposite end of the directory. Rollback shares all
/// unchanged pages. Polling and role checks touch only the live frontier.
const REQUEST_PAGE: usize = 64;
type RequestPage = [Option<Arc<RequestRow>>; REQUEST_PAGE];

#[derive(Clone, Debug)]
struct RequestRow {
    id: String,
    request: Arc<ExternalRequest>,
}

#[derive(Clone, Debug, Default)]
pub struct Outbox {
    external: Arc<std::collections::HashMap<String, usize>>,
    pages: Arc<BTreeMap<usize, Arc<RequestPage>>>,
    count: usize,
    live: Arc<KeySet<usize>>,
    changed: Vec<usize>,
    all_changed: bool,
}

impl Outbox {
    pub fn new() -> Self { Self::default() }

    pub(crate) fn from_rows(_labels: nexus::Labels, rows: impl IntoIterator<Item=(String, ExternalRequest)>) -> Self {
        let mut table = Self::default();
        for (id, request) in rows { table.insert(id, request); }
        table.changed.clear();
        table.all_changed = true;
        table
    }

    fn allocated(id: &str) -> Option<usize> {
        let n = id.strip_prefix("request:")?;
        if n.starts_with('+') || (n.len() > 1 && n.starts_with('0')) { return None; }
        n.parse::<usize>().ok().filter(|v| *v <= usize::MAX / 2)
    }

    fn address(&self, id: &str) -> Option<usize> {
        Self::allocated(id).or_else(|| self.external.get(id).copied())
    }

    fn row(&self, i: usize) -> Option<&RequestRow> {
        self.pages.get(&(i / REQUEST_PAGE))?[i % REQUEST_PAGE].as_deref()
    }

    fn slot(&mut self, i: usize) -> &mut Option<Arc<RequestRow>> {
        let page = Arc::make_mut(&mut self.pages).entry(i / REQUEST_PAGE)
            .or_insert_with(|| Arc::new(std::array::from_fn(|_| None)));
        &mut Arc::make_mut(page)[i % REQUEST_PAGE]
    }

    pub fn len(&self) -> usize { self.count }
    pub fn is_empty(&self) -> bool { self.count == 0 }
    pub fn contains_key(&self, id: &str) -> bool { self.get(id).is_some() }

    pub(crate) fn by_id(&self, id: &RequestId) -> Option<&ExternalRequest> {
        match id {
            RequestId::Row(n) if *n <= (usize::MAX / 2) as u64 => Some(&self.row(*n as usize)?.request),
            RequestId::Row(_) => self.get(&id.text()),
            RequestId::Imported(s) => self.get(s),
        }
    }

    pub fn get(&self, id: &str) -> Option<&ExternalRequest> {
        Some(&self.row(self.address(id)?)?.request)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ExternalRequest> {
        let label = self.address(id)?;
        self.row(label)?;
        self.changed.push(label);
        Arc::make_mut(&mut self.live).insert(label);
        let row = Arc::make_mut(self.slot(label).as_mut()?);
        Some(Arc::make_mut(&mut row.request))
    }

    pub fn values_mut(&mut self) -> std::vec::IntoIter<&mut ExternalRequest> {
        self.all_changed = true;
        let mut rows = Vec::with_capacity(self.count);
        let live = Arc::make_mut(&mut self.live);
        for (&page, block) in Arc::make_mut(&mut self.pages) {
            for (i, slot) in Arc::make_mut(block).iter_mut().enumerate() {
                if let Some(row) = slot {
                    live.insert(page * REQUEST_PAGE + i);
                    let row = Arc::make_mut(row);
                    rows.push((&row.id, Arc::make_mut(&mut row.request)));
                }
            }
        }
        rows.sort_unstable_by_key(|(id,_)| *id);
        rows.into_iter().map(|(_,r)| r).collect::<Vec<_>>().into_iter()
    }

    pub fn insert(&mut self, id: String, request: impl Into<Arc<ExternalRequest>>) -> Option<Arc<ExternalRequest>> {
        let request = request.into();
        let label = self.address(&id).unwrap_or_else(|| {
            let row = usize::MAX - self.external.len();
            Arc::make_mut(&mut self.external).insert(id.clone(), row);
            row
        });
        self.changed.push(label);
        let live = Arc::make_mut(&mut self.live);
        if request.status.is_terminal() { live.remove(&label); } else { live.insert(label); }
        let old = self.slot(label).replace(Arc::new(RequestRow { id, request }));
        if old.is_none() { self.count += 1; }
        old.map(|r| r.request.clone())
    }

    pub fn remove(&mut self, id: &str) -> Option<Arc<ExternalRequest>> {
        let label = self.address(id)?;
        self.row(label)?;
        let old = self.slot(label).take()?;
        self.count -= 1;
        Arc::make_mut(&mut self.live).remove(&label);
        self.all_changed = true;
        Some(old.request.clone())
    }

    /// A mutable borrow may have just closed a request. Filter it immediately,
    /// even before the epoch consumes its write notification.
    pub(crate) fn pending(&self) -> impl Iterator<Item=&ExternalRequest> {
        let mut rows: Vec<_> = self.live.iter().filter_map(|key| self.row(*key))
            .filter(|r| !r.request.status.is_terminal()).collect();
        rows.sort_unstable_by_key(|r| &r.id);
        rows.into_iter().map(|r| &*r.request)
    }

    pub fn iter(&self) -> std::vec::IntoIter<(&String, &ExternalRequest)> {
        let mut rows: Vec<_> = self.pages.values().flat_map(|page| page.iter().flatten())
            .map(|row| (&row.id, &*row.request)).collect();
        rows.sort_unstable_by_key(|(id,_)| *id);
        rows.into_iter()
    }

    pub fn values(&self) -> impl Iterator<Item=&ExternalRequest> { self.iter().map(|(_,r)| r) }
    pub fn keys(&self) -> impl Iterator<Item=&String> { self.iter().map(|(id,_)| id) }

    pub(crate) fn take_changed(&mut self) -> Option<Vec<usize>> {
        let changed = std::mem::take(&mut self.changed);
        let all = std::mem::take(&mut self.all_changed);
        if all {
            self.live = Arc::new(self.live.iter().copied().filter(|key| {
                self.row(*key).is_some_and(|r| !r.request.status.is_terminal())
            }).collect());
            return None;
        }
        for &key in &changed {
            if self.row(key).is_some_and(|r| r.request.status.is_terminal()) {
                Arc::make_mut(&mut self.live).remove(&key);
            }
        }
        Some(changed)
    }

    pub(crate) fn instance(&self, key: usize) -> Option<&str> {
        Some(&self.row(key)?.request.instance_id)
    }
}

impl PartialEq for Outbox {
    fn eq(&self, other: &Self) -> bool { self.iter().eq(other.iter()) }
}
impl Eq for Outbox {}

impl std::ops::Index<&str> for Outbox {
    type Output = ExternalRequest;
    fn index(&self, id: &str) -> &Self::Output { self.get(id).expect("unknown request") }
}

impl FromIterator<(String, ExternalRequest)> for Outbox {
    fn from_iter<I: IntoIterator<Item = (String, ExternalRequest)>>(iter: I) -> Self {
        Self::from_rows(nexus::Labels::default(), iter)
    }
}

impl<'a> IntoIterator for &'a Outbox {
    type Item = (&'a String, &'a ExternalRequest);
    type IntoIter = std::vec::IntoIter<Self::Item>;
    fn into_iter(self) -> Self::IntoIter { self.iter() }
}

#[cfg(test)]
mod runtime_ids {
    use super::*;

    #[test]
    fn local_ids_keep_checkpoint_spelling_and_search_order() {
        let ids = ["", "occurrence", "occurrence:+4", "occurrence:0", "occurrence:04",
            "occurrence:10", "occurrence:18446744073709551615", "occurrence:2", "other:4"];
        for id in ids {
            let row = OccurrenceId::parse(id);
            assert_eq!(row.text(), id);
            for other in ids {
                assert_eq!(row.cmp_text(other), id.cmp(other));
            }
        }
        assert_eq!(Outbox::allocated("request:4"), Some(4));
        for id in ["request:+4", "request:04", "external:4"] {
            assert_eq!(Outbox::allocated(id), None);
            assert_eq!(RequestId::parse(id).text(), id);
        }
    }
}
