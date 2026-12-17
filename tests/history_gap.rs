//! History gaps in the world's event stream (spec 19.1 step 2, 20; AT-33; NEXUS §10, I-15, I-16). The domain
//! reads the world through `WorldView`: the reference world in memory, or any `nexus::Provider` through
//! `ProviderView`. A provider withholds from a scoped observer what it may not read, and its page's cursor still
//! advances past the events withheld (I-16): that is not a gap. A journal that has lost an event is: the epoch
//! stops on it, its cursor where it was, until the world supplies the missing event.

use nexus::provider::{event_readable, EventPage, ProjectionPage, PUBLIC_POLICY, WITNESSED};
use omen::domain::{DomainConfig, OmenDomain};
use omen::logic::{CondExpr, TriBool};
use omen::nexus_world::ProviderView;
use omen::schema::{ContentPack, GraphDef, NodeDef, NodeKind, OutcomeDef};
use nexus::NarrativeRunner;
use std::collections::{BTreeMap, BTreeSet};

/// A world behind NEXUS's contract whose journal is kept by sequence. A sequence can be committed after the one
/// after it (a gap that closes), and an event can be withheld from a scoped observer while the page's cursor still
/// advances past it, as the contract asks (I-16). It answers the world's journal and nothing else: the graphs below
/// ask the world no question, their conditions are on events.
struct JournalWorld {
    instance_id: String,
    tick: nexus::Tick,
    revision: u64,
    /// The last sequence assigned: the journal's head.
    head: u64,
    /// The committed events by sequence. A sequence assigned and left uncommitted is a gap.
    journal: BTreeMap<u64, nexus::Event>,
}

impl JournalWorld {
    fn new(instance_id: &str) -> Self {
        JournalWorld { instance_id: instance_id.into(), tick: 0, revision: 0, head: 0, journal: BTreeMap::new() }
    }

    fn frontier(&self) -> nexus::Frontier {
        nexus::Frontier { revision: nexus::Revision(format!("r{}", self.revision)), cursor: self.head, tick: self.tick }
    }

    /// Commits an event at `sequence`; the head moves to it if it was behind. `visibility` is the event's policy
    /// (`witnessed`: only the ids in `witnesses` read it).
    fn commit(&mut self, sequence: u64, event_type: &str, tick: nexus::Tick, visibility: &str, witnesses: &[&str]) {
        self.head = self.head.max(sequence);
        self.revision += 1;
        self.tick = self.tick.max(tick);
        self.journal.insert(
            sequence,
            nexus::Event {
                event_id: format!("{}:event:{sequence}", self.instance_id),
                source: self.instance_id.clone(),
                sequence,
                tick,
                event_type: event_type.into(),
                actor_id: None,
                subject_ids: Vec::new(),
                payload: nexus::Value::map([("witnesses", nexus::Value::List(witnesses.iter().map(|w| (*w).into()).collect()))]),
                cause_event_ids: Vec::new(),
                correlation_id: None,
                visibility: visibility.into(),
                schema_version: 1,
            },
        );
    }
}

impl nexus::Provider for JournalWorld {
    fn describe(&self) -> nexus::ServiceDescriptor {
        let mut d = nexus::ServiceDescriptor::new(&self.instance_id, "journal_world", "1");
        d.capabilities = BTreeSet::from([nexus::cap::STATE_QUERY.into(), nexus::cap::HISTORY_READ.into()]);
        d
    }

    fn get_frontier(&self, _scope: &str) -> nexus::Result<nexus::Frontier> {
        Ok(self.frontier())
    }

    fn query_at(&self, _frontier: Option<&nexus::Frontier>, _query: &nexus::Value, _observer: &nexus::Observer) -> nexus::Result<ProjectionPage> {
        Ok(ProjectionPage { frontier: self.frontier(), items: Vec::new() })
    }

    fn read_events(&self, scope: &str, after: nexus::Cursor, through: Option<nexus::Cursor>, filter: &nexus::EventFilter, observer: &nexus::Observer, limit: usize) -> nexus::Result<EventPage> {
        assert_eq!(scope, nexus::journal::WORLD, "the mock keeps the world journal");
        if after > self.head || through.map_or(false, |t| t > self.head) {
            return Err(nexus::NexusError::new(nexus::ErrorCode::StaleCursor, "cursor beyond the journal head"));
        }
        // `limit` bounds the range examined, in sequence order.
        let end = through.unwrap_or(self.head).min(after.saturating_add(limit as u64));
        let events = self.journal.range((after + 1)..).take_while(|(s, _)| **s <= end).map(|(_, e)| e).filter(|e| event_readable(e, observer) && filter.matches(e)).cloned().map(Into::into).collect();
        // What the observer may not read is left out; the page's cursor is still the end of the range (I-16).
        Ok(EventPage { events, next_cursor: end, frontier: self.frontier() })
    }
}

/// Three narrative nodes, each eligible once the instance has seen an event of its type.
fn pack() -> ContentPack {
    let mut g = GraphDef::new("example:journal", 1);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    for (node, event_type) in [("example:on_first", "example:first"), ("example:on_second", "example:second"), ("example:on_third", "example:third")] {
        let mut n = NodeDef::new(node, "arc", NodeKind::Narrative);
        n.eligibility = CondExpr::EventOccurred { event_type: event_type.into() };
        n.outcomes = vec![OutcomeDef { id: "done".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
        g.add_node(n);
    }
    let mut pack = ContentPack::new("example:pack", "1");
    pack.add_graph(g);
    pack
}

fn domain(world_id: &str) -> (OmenDomain, String) {
    let caps = BTreeSet::from([nexus::cap::STATE_QUERY.into(), nexus::cap::HISTORY_READ.into()]);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", world_id, 1), pack(), &caps).unwrap();
    let inst = dom.instantiate_graph("example:journal", BTreeMap::new(), "start:1").unwrap();
    (dom, inst)
}

fn selected_nodes(dom: &OmenDomain, inst: &str) -> Vec<String> {
    let mut nodes = dom.instances[inst].occurrences.values().map(|o| o.node_id.clone()).collect::<Vec<_>>();
    nodes.sort();
    nodes
}

/// I-16: a scoped observer is not shown event 2, and the page's cursor still advances past it. The domain takes the
/// cursor the page gives (3) and processes what it was shown (1 and 3): no gap.
#[test]
fn an_event_the_observer_may_not_read_is_not_a_gap() {
    let mut world = JournalWorld::new("j:world");
    world.commit(1, "example:first", 1, PUBLIC_POLICY, &[]);
    // Only person:a was there: withheld from every other observer.
    world.commit(2, "example:second", 2, WITNESSED, &["person:a"]);
    world.commit(3, "example:third", 3, PUBLIC_POLICY, &[]);
    let (mut dom, inst) = domain("j:world");
    let view = ProviderView::new(&world, nexus::Observer::scoped("omen:observer", &[]));

    let r = dom.process_epoch(&view, 100).unwrap();
    assert!(!r.history_gap, "an event the observer may not read is not a gap");
    assert_eq!(r.events_processed, 2, "events 1 and 3 reached the domain");
    assert_eq!(dom.world_cursor, 3, "the cursor is the page's, past the withheld event");
    let seen = &dom.instances[&inst].seen_event_types;
    assert!(seen.contains("example:first") && seen.contains("example:third"), "{seen:?}");
    assert!(!seen.contains("example:second"), "the withheld event did not reach the instance");
    assert_eq!(selected_nodes(&dom, &inst), vec!["example:on_first".to_string(), "example:on_third".to_string()], "the nodes whose events arrived are selected, and only they");
    // Nothing is read again: the next epoch starts from 3.
    let again = dom.process_epoch(&view, 100).unwrap();
    assert_eq!((again.events_processed, again.history_gap), (0, false));
    assert_eq!(dom.world_cursor, 3);

    // The same journal, read without restriction, shows all three: the mock withheld event 2, it did not drop it.
    let all = omen::WorldView::events_since(&ProviderView::new(&world, nexus::Observer::unrestricted("omen:all")), 0);
    assert_eq!(all.iter().map(|e| e.sequence).collect::<Vec<_>>(), vec![1, 2, 3]);
}

/// A journal that has lost an event is a gap (spec 20; AT-33): the epoch stops on it, the cursor stays where it was
/// and nothing is selected; the runner's result keeps the flag and names the code the specification requires,
/// `HISTORY_GAP` (spec 22.2). When the world supplies the event, the next epoch reads the whole batch from the
/// cursor that did not move, in the journal's order.
#[test]
fn a_gap_stops_the_epoch_and_resumes_when_the_missing_event_arrives() {
    let mut world = JournalWorld::new("j:world");
    world.commit(1, "example:first", 1, PUBLIC_POLICY, &[]);
    // Sequence 2 is never committed: event 3 follows 1. The missing event is of the same type as event 1, at a
    // later tick, so that which of the two was applied last can be seen.
    world.commit(3, "example:third", 3, PUBLIC_POLICY, &[]);
    let (mut dom, inst) = domain("j:world");
    let observer = nexus::Observer::unrestricted("omen:all");

    let epoch = NarrativeRunner::run_epoch(&mut dom, &world, &observer, 100).unwrap();
    assert_eq!(epoch.get("history_gap"), Some(&true.into()), "the gap is the flag it was");
    assert_eq!(epoch.get("code"), Some(&nexus::Value::from("HISTORY_GAP")), "and it is named as the code the specification requires (22.2)");
    for key in ["events_processed", "occurrences_selected", "requests_created"] {
        assert_eq!(epoch.get(key), Some(&nexus::Value::from(0i64)), "{key}: the epoch's work was suspended on the gap");
    }
    assert_eq!(dom.world_cursor, 0, "the cursor did not move past the gap");
    assert!(selected_nodes(&dom, &inst).is_empty(), "nothing was selected while the gap was open: {:?}", selected_nodes(&dom, &inst));

    // The world supplies the missing event.
    world.commit(2, "example:first", 2, PUBLIC_POLICY, &[]);
    let r = dom.process_epoch(&ProviderView::new(&world, observer.clone()), 100).unwrap();
    assert!(!r.history_gap);
    assert_eq!(r.events_processed, 3, "the whole batch, from the cursor that had not moved");
    assert_eq!(dom.world_cursor, 3);
    let state = &dom.instances[&inst];
    assert_eq!(state.event_last_tick.get("example:first"), Some(&2), "event 2 was applied after event 1, as the journal orders them");
    assert!(state.seen_event_types.contains("example:third"));
    assert_eq!(selected_nodes(&dom, &inst), vec!["example:on_first".to_string(), "example:on_third".to_string()], "the nodes whose events arrived are selected, and only they");

    // Nothing is left to read, and a clean epoch carries no code.
    let again = NarrativeRunner::run_epoch(&mut dom, &world, &observer, 100).unwrap();
    assert_eq!((again.get("events_processed"), again.get("history_gap"), again.get("code")), (Some(&nexus::Value::from(0i64)), Some(&false.into()), Some(&nexus::Value::Null)));
}
