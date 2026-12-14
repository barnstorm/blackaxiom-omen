//! The world adapter loop through NEXUS with a world that is not EDICT (spec 16.1 steps 5-8; AT-43: "Queued command
//! and correlated final result follow the specified loop."). The world queues the command it is sent and finishes it
//! a tick later; the composition carries the request out and the result back.

use nexus::ownership::family;
use nexus::provider::{EventPage, ProjectionPage};
use nexus::{cap, Advance, Composition, Cursor, Frontier, Intent, Observer, Provider, Receipt, Result, Revision, ServiceDescriptor, SharedQuery, Slots, Status, Tick, Value};
use omen::{load, DomainConfig, OccurrenceStatus, OmenDomain, RequestStatus};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct QueueWorld {
    tick: Tick,
    rev: u64,
    /// Operation id -> the tick it was taken and the action.
    taken: BTreeMap<String, (Tick, String)>,
    submissions: usize,
}

impl Provider for QueueWorld {
    fn describe(&self) -> ServiceDescriptor {
        let mut d = ServiceDescriptor::new("queue:world", "queue_world", "1");
        d.authority_scopes = vec![family::FACTS.into()];
        d.capabilities = BTreeSet::from([cap::STATE_QUERY.into(), cap::HISTORY_READ.into(), cap::ACTION_SUBMIT.into(), cap::ACTION_STATUS.into()]);
        d
    }
    fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
        Ok(Frontier { revision: Revision(format!("r{}", self.rev)), cursor: 0, tick: self.tick })
    }
    fn query_at(&self, _f: Option<&Frontier>, q: &Value, _o: &Observer) -> Result<ProjectionPage> {
        let items = match SharedQuery::try_from_value(q)? {
            Some(SharedQuery::EntitiesOfType { .. }) => vec![],
            _ => vec![],
        };
        Ok(ProjectionPage { frontier: self.get_frontier("")?, items })
    }
    fn read_events(&self, _s: &str, _a: Cursor, _t: Option<Cursor>, _f: &nexus::EventFilter, _o: &Observer, _l: usize) -> Result<EventPage> {
        Ok(EventPage { events: vec![], next_cursor: 0, frontier: self.get_frontier("")? })
    }
    fn submit(&mut self, intent: &Intent) -> Result<Receipt> {
        self.submissions += 1;
        self.taken.entry(intent.operation_id.clone()).or_insert((self.tick, intent.action_type.clone()));
        Ok(Receipt::new(&intent.operation_id, Status::Queued))
    }
    fn status(&self, operation_id: &str) -> Result<Receipt> {
        let (taken_at, _) = self.taken.get(operation_id).ok_or_else(|| nexus::NexusError::new(nexus::ErrorCode::UnknownReference, operation_id))?;
        Ok(Receipt::new(operation_id, if self.tick > *taken_at { Status::Completed } else { Status::Queued }))
    }
}

impl Advance for QueueWorld {
    fn advance_to(&mut self, target: Tick, _budget: usize) -> Result<Frontier> {
        self.tick = target;
        self.rev += 1;
        self.get_frontier("")
    }
}

const PACK: &str = r#"{"pack_id": "t:pack", "graphs": {"t:g": {
    "nodes": [{"id": "t:fetch", "kind": "world_action",
               "start_effects": [{"type": "request_world_action", "action": "t:fetch_water"}],
               "outcomes": [{"id": "fetched", "when": {"op": "request_result_is", "value": "completed"}}]}],
    "completion_condition": {"op": "outcome_is", "node": "t:fetch", "outcome": "fetched"}
}}}"#;

#[test]
fn at43_a_queued_command_and_its_correlated_final_result_follow_the_adapter_loop() {
    let mut world = QueueWorld::default();
    let pack = load::content_pack(&nexus::json::parse(PACK).unwrap()).unwrap();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "queue:world", 1), pack, &world.describe().capabilities).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    let slots = Slots { clock: "host:clock".into(), world: Some("queue:world".into()), narrative: Some("omen:d".into()), ..Slots::default() };
    let mut comp = Composition::new("sess:adapter", &slots, &[&world]).unwrap();
    let obs = Observer::unrestricted("coord");
    let occ = |dom: &OmenDomain| dom.instances[&inst].occurrences.values().next().cloned();

    // Tick 1: the narrative selects the development and commits its request; the composition sends it; the world
    // queues it. A queued receipt resolves nothing.
    comp.step_tick(&mut world, None, Some(&mut dom), &obs, 1, 100).unwrap();
    let o = occ(&dom).expect("selected");
    assert_eq!(o.status, OccurrenceStatus::Active);
    assert_eq!(o.outcome_id, None);
    let request = &dom.outbox[&o.request_ids[0]];
    assert_eq!(request.status, RequestStatus::Dispatched, "queued at the world, not finished");
    assert_eq!(world.submissions, 1);
    assert_eq!(world.taken.values().map(|(_, a)| a.as_str()).collect::<Vec<_>>(), vec!["t:fetch_water"]);

    // Tick 2: the world has finished it; the composition gives the narrative the final result under the request id,
    // and the occurrence resolves with the outcome the result matches. The request is not sent again.
    comp.step_tick(&mut world, None, Some(&mut dom), &obs, 2, 100).unwrap();
    let o = occ(&dom).unwrap();
    assert_eq!((o.status, o.outcome_id.as_deref()), (OccurrenceStatus::Resolved, Some("fetched")));
    assert_eq!(dom.outbox[&o.request_ids[0]].status, RequestStatus::Completed);
    assert_eq!(world.submissions, 1, "one command for one request");
    assert_eq!(dom.instances[&inst].status, omen::InstanceStatus::Resolved);
    dom.check_invariants().unwrap();
}
