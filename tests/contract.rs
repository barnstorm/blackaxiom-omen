//! OMEN speaking NEXUS's contract: any `nexus::Provider` as the domain's world (ARC-005, I-02, I-10),
//! shared family scopes (NEXUS §7), and `NarrativeRunner` for the contract-only composition.

use nexus::ownership::family;
use nexus::provider::ProjectionPage;
use nexus::{cap, Advance, Checkpoint, Composition, Cursor, Event, Frontier, Intent, NarrativeRunner, Observer, Provider, Result, Revision, ServiceDescriptor, SharedQuery, Slots, Status, Tick, Value};
use omen::domain::{DomainConfig, OmenDomain};
use omen::logic::{CondExpr, TriBool};
use omen::nexus_world::ProviderView;
use omen::schema::{ContentPack, GraphDef, NarrativeEffect, NodeDef, NodeKind, OutcomeDef, RoleDef};
use omen::{scenario, ReferenceNarrativeWorld, WorldView};
use std::collections::BTreeSet;

fn s(x: &str) -> Value {
    x.into()
}

/// How the mock answers the shared `entities_of_type` query.
#[derive(Clone, Copy, PartialEq)]
enum TypeQuery {
    /// It lists `individual:7` as an individual once an event names it, and nothing else.
    Answer,
    /// It does not answer the query (`UNSUPPORTED`): a world that keeps no entity types (rule 1).
    Unsupported,
    /// The read fails (`PROVIDER_UNAVAILABLE`).
    Failing,
}

struct TinyWorld {
    tick: Tick,
    rev: u64,
    events: Vec<Event>,
    attrs: Vec<(String, String, Value)>,
    types: TypeQuery,
}

impl TinyWorld {
    fn new() -> Self {
        TinyWorld { tick: 0, rev: 0, events: Vec::new(), attrs: Vec::new(), types: TypeQuery::Answer }
    }
    fn frontier(&self) -> Frontier {
        Frontier { revision: Revision(format!("r{}", self.rev)), cursor: self.events.len() as u64, tick: self.tick }
    }
    fn emit(&mut self, event_type: &str, subject: &str) {
        let seq = (self.events.len() + 1) as u64;
        self.events.push(Event {
            event_id: format!("tiny:ev:{seq}"),
            source: "tiny:world".into(),
            sequence: seq,
            tick: self.tick,
            event_type: event_type.into(),
            actor_id: None,
            subject_ids: vec![subject.into()],
            payload: Value::Map(Default::default()),
            cause_event_ids: vec![],
            correlation_id: None,
            visibility: nexus::provider::PUBLIC_POLICY.into(),
            schema_version: 1,
        });
    }
}

impl Provider for TinyWorld {
    fn describe(&self) -> ServiceDescriptor {
        let mut d = ServiceDescriptor::new("tiny:world", "tiny_world", "1");
        d.authority_scopes = vec![family::FACTS.into()];
        d.capabilities = BTreeSet::from([cap::STATE_QUERY.into(), cap::HISTORY_READ.into()]);
        d
    }
    fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
        Ok(self.frontier())
    }
    fn query_at(&self, _f: Option<&Frontier>, q: &Value, _o: &Observer) -> Result<ProjectionPage> {
        let query = SharedQuery::try_from_value(q)?.expect("shared query");
        if let SharedQuery::EntitiesOfType { .. } = &query {
            match self.types {
                TypeQuery::Answer => {}
                TypeQuery::Unsupported => return Err(nexus::NexusError::new(nexus::ErrorCode::Unsupported, "this world keeps no entity types")),
                TypeQuery::Failing => return Err(nexus::NexusError::new(nexus::ErrorCode::ProviderUnavailable, "the world is not answering")),
            }
        }
        let items = match query {
            SharedQuery::EntityAttr { entity_id, key } => self.attrs.iter().filter(|(e, k, _)| e == &entity_id && k == &key).map(|(_, _, v)| Value::map([("value", v.clone())])).collect(),
            SharedQuery::EntityAvailable { entity_id } => vec![Value::map([("available", (entity_id == "individual:7").into())])],
            SharedQuery::EntitiesOfType { entity_type } if entity_type == "individual" && self.events.iter().any(|e| e.subject_ids.iter().any(|s| s == "individual:7")) => {
                vec![Value::map([("id", "individual:7".into()), ("entity_type", "individual".into())])]
            }
            _ => vec![],
        };
        Ok(ProjectionPage { frontier: self.frontier(), items })
    }
    fn read_events(&self, scope: &str, after: Cursor, through: Option<Cursor>, filter: &nexus::EventFilter, o: &Observer, limit: usize) -> Result<nexus::provider::EventPage> {
        assert_eq!(scope, nexus::journal::WORLD, "the mock keeps the world journal");
        let events = self.events.iter().filter(|e| e.sequence > after && through.map_or(true, |t| e.sequence <= t)).take(limit).filter(|e| o.may_read(&e.visibility) && filter.matches(e)).cloned().collect();
        Ok(nexus::provider::EventPage { events, next_cursor: self.events.len() as u64, frontier: self.frontier() })
    }
}

impl Advance for TinyWorld {
    fn advance_to(&mut self, target: Tick, _budget: usize) -> Result<Frontier> {
        self.tick = target;
        self.rev += 1;
        Ok(self.frontier())
    }
}

fn caps() -> BTreeSet<String> {
    [cap::STATE_QUERY, cap::HISTORY_READ, cap::ACTION_SUBMIT, cap::PRESENTATION_DISCLOSE].iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_domain_reads_any_nexus_provider_and_declares_family_scopes_without_unbacked_capabilities() {
    let mut world = TinyWorld::new();
    world.attrs.push(("individual:7".into(), "name".into(), "Bess".into()));
    let view = ProviderView::new(&world, Observer::unrestricted("omen"));
    assert_eq!(view.world_id(), "tiny:world");
    assert_eq!(view.entity_attr("individual:7", "name"), Some("Bess".into()));
    assert_eq!(view.entity_available("individual:7"), Some(true));
    assert_eq!(view.entities_of_type("individual"), Vec::<String>::new());
    assert_eq!(view.relationship("a", "b", "trust"), None);

    let dom = OmenDomain::create_domain(DomainConfig::new("d1", "tiny:world", 1), scenario::inquiry_pack(), &caps()).unwrap();
    let desc = Provider::describe(&dom);
    for s in [family::GRAPH_INSTANCES, family::OBLIGATIONS, family::ASSERTIONS] {
        assert!(desc.authority_scopes.contains(&s.to_string()), "{s} missing from {:?}", desc.authority_scopes);
    }
    assert!(desc.authority_scopes.iter().all(|s| !s.starts_with("omen:")));
    // Advertised because something is behind it: the domain speaks `nexus::Checkpoint`, export and restore
    // (`tests/restore.rs`).
    assert!(desc.has(cap::CHECKPOINT_EXPORT));
    assert!(desc.has(cap::CHECKPOINT_RESTORE), "the domain restores what it exports, so restore is advertised");
    assert_eq!(Checkpoint::export_checkpoint(&dom).unwrap(), dom.export_checkpoint());
    assert_eq!(Checkpoint::state_hash(&dom), dom.state_hash());
}

#[test]
fn narrative_runner_runs_an_epoch_over_the_contract_without_advancing_world_time() {
    let mut world = TinyWorld::new();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d2", "tiny:world", 1), scenario::inquiry_pack(), &caps()).unwrap();
    dom.instantiate_graph("example:inquiry", Default::default(), "inst:1").unwrap();
    let obs = Observer::unrestricted("coord");

    let slots = Slots { clock: "host:clock".into(), world: Some("tiny:world".into()), narrative: Some("omen:d2".into()), ..Slots::default() };
    let mut comp = Composition::new("sess:omen", &slots, &[&world]).unwrap();
    world.emit("example:review_requested", "individual:7");
    let rep = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 1, 100).unwrap();
    let epoch = rep.narrative_epoch.unwrap();
    assert_eq!(epoch.get("events_processed").and_then(Value::as_int), Some(1), "the event committed by the world reached the narrative");
    assert_eq!(rep.tick, 1);
    assert_eq!(world.tick, 1, "the narrative epoch did not advance the world");

    // The composition checks I-10 itself; a narrative that moved the clock would be refused.
    let pending = dom.pending_requests();
    assert!(pending.iter().all(|r| r.get("request_id").and_then(Value::as_str).is_some()));
}

#[test]
fn a_submitted_intent_is_an_input_the_domain_accepts() {
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d3", "tiny:world", 1), scenario::inquiry_pack(), &caps()).unwrap();
    let inst = dom.instantiate_graph("example:inquiry", Default::default(), "cmd:1").unwrap();
    let suspend = Intent { operation_id: "op:1".into(), issuer_id: "host".into(), actor_ref: None, action_type: "core:suspend_instance".into(), schema_version: 1, effective_tick: None, expected_revisions: Default::default(), execution_epoch: None, parameters: Value::map([("instance_id", inst.clone().into())]) };
    let r = Provider::submit(&mut dom, &suspend).unwrap();
    assert_eq!(r.operation_id, "op:1");
    assert!(matches!(r.status, Status::Completed | Status::Accepted), "the input was applied, not dropped: {r:?}");
    // An input that names nothing is refused with its reason, not accepted.
    let bad = Intent { operation_id: "op:2".into(), parameters: Value::map([("instance_id", "inst:none".into())]), ..suspend };
    assert_eq!(Provider::submit(&mut dom, &bad).unwrap_err().code, nexus::ErrorCode::UnknownReference);
    assert_eq!(NarrativeRunner::submit_narrative_input(&mut dom, "op:3", "core:resume_instance", Value::map([("instance_id", inst.into())])).unwrap().status, Status::Completed);
}

#[test]
fn one_event_type_the_domain_reads_the_worlds_nexus_events_unchanged() {
    // Rule 2: OMEN had its own ProviderWorldEvent and copied each NEXUS event into it with injected keys. The
    // domain now reads nexus::Event as the world gives it; the reference world emits nexus::Events with their
    // identity (event id, source journal, sequence) as NEXUS 10 asks.
    let mut w = TinyWorld::new();
    w.emit("example:report_found", "individual:1");
    let view = ProviderView::new(&w, Observer::unrestricted("test"));
    let evs = view.events_since(0);
    assert_eq!(evs, vec![w.events[0].clone()], "passed through, nothing added");
    assert!(view.events_since(1).is_empty());

    let mut r = ReferenceNarrativeWorld::new("ref:world");
    let seq = r.emit_event("example:review_requested", Value::map([("place", s("place:square"))]));
    let ev = &r.events[0];
    assert_eq!((ev.sequence, seq), (1, 1));
    assert_eq!(ev.event_id, "ref:world:event:1");
    assert_eq!(ev.source, "ref:world");
    assert_eq!(ev.event_type, "example:review_requested");
    assert_eq!(ev.visibility, nexus::provider::PUBLIC_POLICY);
    assert_eq!(ev.payload.get("place").and_then(Value::as_str), Some("place:square"));
    assert_eq!(WorldView::events_since(&r, 0), vec![ev.clone()]);
}
/// NEXUS §14 (AUTH-003, AUTH-004): the composition reads `actor_id` and `graph_id` from the top level of a
/// narrative request, to put a request that names an actor to that actor's decision authority and to the world only
/// on its acceptance. The actor a request names is whoever fills the node's `actor_role`, kept in the request's
/// parameters; the graph is the instance's. Both are at the top level, and the parameters are as they were.
#[test]
fn pending_requests_name_the_actor_and_the_graph_at_the_top_level() {
    let mut g = GraphDef::new("example:trial", 1);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    g.add_role(RoleDef::dynamic("example:witness", "individual"));
    let mut n = NodeDef::new("example:hearing", "arc", NodeKind::WorldAction);
    n.roles = vec!["example:witness".into()];
    n.start_effects = vec![
        NarrativeEffect::RequestWorldAction { action_type: "example:testify".into(), actor_role: Some("example:witness".into()), parameters: Value::map([("under_oath", true.into())]) },
        NarrativeEffect::RequestWorldAction { action_type: "example:record".into(), actor_role: None, parameters: Value::map([]) },
    ];
    n.outcomes = vec![OutcomeDef { id: "done".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    g.add_node(n);
    let mut pack = ContentPack::new("example:pack", "1");
    pack.add_graph(g);

    let mut w = ReferenceNarrativeWorld::new("ref:world");
    w.add_entity("person:a", "individual", true);
    w.add_entity("person:b", "individual", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "ref:world", 1), pack, &w.capabilities()).unwrap();
    dom.instantiate_graph("example:trial", Default::default(), "start:1").unwrap();
    dom.process_epoch(&w, 100).unwrap();

    let pending = NarrativeRunner::pending_requests(&dom);
    let request = |action: &str| pending.iter().find(|r| r.get("action_type").and_then(Value::as_str) == Some(action)).unwrap_or_else(|| panic!("{action} not in {pending:?}"));
    let testify = request("example:testify");
    assert_eq!(testify.get("graph_id"), Some(&s("example:trial")), "the graph is at the top level");
    assert_eq!(testify.get("actor_id"), Some(&s("person:a")), "the actor is at the top level: whoever fills example:witness, the first in id order");
    assert_eq!(testify.get("parameters"), Some(&Value::map([("under_oath", true.into()), ("actor_id", s("person:a"))])), "the parameters are as they were");
    let record = request("example:record");
    assert_eq!(record.get("graph_id"), Some(&s("example:trial")));
    assert_eq!(record.get("actor_id"), Some(&Value::Null), "a request that names no actor says so: an opportunity, not a motivation request");
    for key in ["request_id", "instance_id", "occurrence_id", "target_adapter", "action_type", "created_tick", "deadline_tick", "correlation_id", "status"] {
        assert!(testify.get(key).is_some(), "{key} missing: {testify:?}");
    }
}


/// Spec 19.2: "When a limit is reached, return `WORK_LIMIT_REACHED` and preserve pending work." The runner's
/// result names it in `code`, as it names `HISTORY_GAP` (spec 22.2), with the candidates left and why; the work is
/// done by a later epoch.
#[test]
fn the_narrative_runner_names_a_reached_work_limit_in_its_code_and_the_pending_work_is_preserved() {
    let mut g = GraphDef::new("example:three", 1);
    for id in ["example:a", "example:b", "example:c"] {
        let mut n = NodeDef::new(id, "arc", NodeKind::Observe);
        n.outcomes.push(OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] });
        g.add_node(n);
    }
    g.completion_condition = CondExpr::Lit(TriBool::False);
    let mut pack = ContentPack::new("example:limit", "1");
    pack.add_graph(g);
    let mut world = TinyWorld::new();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d6", "tiny:world", 1), pack, &caps()).unwrap();
    let inst = dom.instantiate_graph("example:three", Default::default(), "inst:1").unwrap();
    let obs = Observer::unrestricted("coord");
    let left = |epoch: &Value| -> Vec<(String, String)> {
        let text = |d: &Value, key: &str| d.get(key).and_then(Value::as_str).unwrap().to_string();
        epoch.get("deferred").and_then(Value::as_list).unwrap().iter().map(|d| (text(d, "node_id"), text(d, "reason"))).collect()
    };
    let pair = |node: &str, reason: &str| (node.to_string(), reason.to_string());

    // The runner, called as B5 calls it, with a budget of one occurrence.
    let epoch = NarrativeRunner::run_epoch(&mut dom, &world, &obs, 1).unwrap();
    assert_eq!(epoch.get("occurrences_selected").and_then(Value::as_int), Some(1));
    assert_eq!(epoch.get("work_limit_reached"), Some(&true.into()));
    assert_eq!(epoch.get("code"), Some(&s("WORK_LIMIT_REACHED")));
    assert_eq!(epoch.get("code"), Some(&s(nexus::ErrorCode::WorkLimitReached.as_str())), "the shared error code, by its one name");
    assert_eq!(left(&epoch), vec![pair("example:a", "REPEAT_EXHAUSTED"), pair("example:b", "WORK_LIMIT_REACHED"), pair("example:c", "WORK_LIMIT_REACHED")]);

    // Through the composition's tick: the same result, and the tick goes on (a work limit is not a gap).
    let slots = Slots { clock: "host:clock".into(), world: Some("tiny:world".into()), narrative: Some("omen:d6".into()), ..Slots::default() };
    let mut comp = Composition::new("sess:limit", &slots, &[&world]).unwrap();
    let rep = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 1, 1).unwrap();
    let epoch = rep.narrative_epoch.unwrap();
    assert_eq!((epoch.get("occurrences_selected").and_then(Value::as_int), epoch.get("code")), (Some(1), Some(&s("WORK_LIMIT_REACHED"))));
    assert_eq!(left(&epoch), vec![pair("example:a", "REPEAT_EXHAUSTED"), pair("example:b", "REPEAT_EXHAUSTED"), pair("example:c", "WORK_LIMIT_REACHED")]);

    // A budget that is enough: the pending node is selected with no new event, and no code is returned.
    let rep = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 2, 100).unwrap();
    let epoch = rep.narrative_epoch.unwrap();
    assert_eq!(epoch.get("occurrences_selected").and_then(Value::as_int), Some(1));
    assert_eq!((epoch.get("work_limit_reached"), epoch.get("code")), (Some(&false.into()), Some(&Value::Null)));
    assert_eq!(dom.instances[&inst].occurrences.len(), 3);
}

/// OM-01.T1 over the contract: "A permitted state change activates an applicable template and binds valid
/// contextual roles without a template-specific controller." The world commits an event; the composition's tick
/// runs the narrative epoch (B5); the template the content declares for that event is started with its role bound
/// from the event. Nothing in the host names the template.
#[test]
fn a_committed_world_event_starts_the_template_declared_for_it_through_the_composition_tick() {
    let json = r#"{
      "pack_id": "example:declared", "version": "1",
      "graphs": {"example:review": {
        "roles": [{"id": "example:reviewer", "entity_type": "individual", "mode": "context", "context_key": "reviewer"}],
        "nodes": [{"id": "example:open_review", "kind": "narrative", "roles": ["example:reviewer"], "outcomes": [{"id": "opened", "order": 1}]}],
        "completion_condition": {"op": "outcome_is", "node": "example:open_review", "outcome": "opened"},
        "activation_triggers": [{"id": "example:on_request", "event_type": "example:review_requested", "context_map": {"reviewer": "$subject"}, "dedup_key": ["reviewer"]}]
      }}
    }"#;
    let pack = omen::load::content_pack(&nexus::json::parse(json).unwrap()).unwrap();
    let mut world = TinyWorld::new();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d7", "tiny:world", 1), pack, &caps()).unwrap();
    let obs = Observer::unrestricted("coord");
    let slots = Slots { clock: "host:clock".into(), world: Some("tiny:world".into()), narrative: Some("omen:d7".into()), ..Slots::default() };
    let mut comp = Composition::new("sess:declared", &slots, &[&world]).unwrap();

    let rep = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 1, 100).unwrap();
    assert!(dom.instances.is_empty(), "no event, no instance");
    assert_eq!(rep.narrative_epoch.unwrap().get("occurrences_selected").and_then(Value::as_int), Some(0));

    world.emit("example:something_else", "individual:7");
    world.emit("example:review_requested", "individual:7");
    let rep = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 2, 100).unwrap();
    let epoch = rep.narrative_epoch.unwrap();
    assert_eq!((epoch.get("events_processed").and_then(Value::as_int), epoch.get("occurrences_selected").and_then(Value::as_int)), (Some(2), Some(1)));
    assert_eq!(dom.instances.len(), 1);
    let inst = dom.instances.values().next().unwrap();
    assert_eq!((inst.graph_id.as_str(), inst.context.get("reviewer")), ("example:review", Some(&s("individual:7"))));
    assert_eq!(inst.bindings["example:reviewer"].entities, vec!["individual:7".to_string()]);
    assert_eq!(inst.status, omen::InstanceStatus::Resolved, "started, its node selected and resolved, and complete, in the tick the event was committed");
    let decision = dom.activation_trace().last().unwrap();
    assert_eq!((decision.activated, decision.event_id.as_deref(), decision.trigger_id.as_str()), (true, Some("tiny:ev:2"), "example:on_request"));

    // The next tick reads nothing new and starts nothing.
    comp.step_tick(&mut world, None, Some(&mut dom), &obs, 3, 100).unwrap();
    assert_eq!(dom.instances.len(), 1);
}

/// OM-01.T1 on the composition path (spec 11.1 step 4: "Apply type, availability, and eligibility predicates"; 9.1:
/// "An unknown value shall not authorize a selection"; spec 20: "Use structured capability declarations for optional
/// operations"). Through the composition tick and `ProviderView`, a world that answers the shared `entities_of_type`
/// query with individuals and no vessel says the individual is not a vessel: nothing starts and the trace says why. A
/// read that fails authorizes nothing. A world that answers the query `UNSUPPORTED` (NEXUS's code for an operation a
/// provider does not offer) declares that it does not answer for types, and the role binds on what it does answer.
#[test]
fn through_the_composition_a_role_s_entity_type_refuses_an_entity_the_world_does_not_list_as_one() {
    let run = |types: TypeQuery| {
        let json = r#"{
          "pack_id": "example:typed", "version": "1",
          "graphs": {"example:voyage": {
            "roles": [{"id": "example:ship", "entity_type": "example:vessel", "mode": "context", "context_key": "ship"}],
            "nodes": [{"id": "example:sail", "kind": "narrative", "roles": ["example:ship"], "outcomes": [{"id": "sailed", "order": 1}]}],
            "completion_condition": {"op": "outcome_is", "node": "example:sail", "outcome": "sailed"},
            "activation_triggers": [{"id": "example:on_launch", "event_type": "example:launched", "context_map": {"ship": "$subject"}, "dedup_key": ["ship"]}]
          }}
        }"#;
        let pack = omen::load::content_pack(&nexus::json::parse(json).unwrap()).unwrap();
        let mut world = TinyWorld::new();
        world.types = types;
        let mut dom = OmenDomain::create_domain(DomainConfig::new("d8", "tiny:world", 1), pack, &caps()).unwrap();
        let obs = Observer::unrestricted("coord");
        let slots = Slots { clock: "host:clock".into(), world: Some("tiny:world".into()), narrative: Some("omen:d8".into()), ..Slots::default() };
        let mut comp = Composition::new("sess:typed", &slots, &[&world]).unwrap();
        world.emit("example:launched", "individual:7");
        let rep = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 1, 100).unwrap();
        let selected = rep.narrative_epoch.unwrap().get("occurrences_selected").and_then(Value::as_int);
        (dom, selected)
    };

    let (dom, selected) = run(TypeQuery::Answer);
    assert_eq!((dom.instances.len(), selected), (0, Some(0)), "an individual is not a vessel: {:?}", dom.activation_trace());
    let last = dom.activation_trace().last().unwrap();
    assert_eq!((last.activated, last.event_id.as_deref()), (false, Some("tiny:ev:1")));
    assert_eq!(last.reason, "ROLE_CONSTRAINT: context role example:ship entity individual:7 is of the wrong entity type; the role takes example:vessel");

    let (dom, selected) = run(TypeQuery::Failing);
    assert_eq!((dom.instances.len(), selected), (0, Some(0)));
    assert_eq!(dom.activation_trace().last().unwrap().reason, "ROLE_CONSTRAINT: context role example:ship entity individual:7 is of an entity type the world cannot say; the role takes example:vessel");

    let (dom, selected) = run(TypeQuery::Unsupported);
    assert_eq!((dom.instances.len(), selected), (1, Some(1)), "{:?}", dom.activation_trace());
    assert_eq!(dom.instances.values().next().unwrap().bindings["example:ship"].entities, vec!["individual:7".to_string()]);
}
