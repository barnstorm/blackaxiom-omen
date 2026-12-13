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
      "pack_id": "example:declared", "version": "1", "schema_version": 2,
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
          "pack_id": "example:typed", "version": "1", "schema_version": 2,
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

/// Spec 16 ("An external request shall contain request ID, occurrence ID, attempt number, target adapter, action type,
/// parameters, binding references, schema version, expected provider revision where applicable, creation tick,
/// deadline, correlation ID, and status") and spec 6 ("Every external reference shall include provider ID, world ID,
/// entity type, and entity ID"): every pending request OMEN hands the composition carries those fields, survives
/// retry and checkpoint restore, and keeps old checkpoints readable.
#[test]
fn pending_requests_carry_spec_16_binding_references_schema_version_and_expected_provider_revision() {
    struct QueuingWorld {
        inner: TinyWorld,
        submitted: Vec<Intent>,
    }

    impl Provider for QueuingWorld {
        fn describe(&self) -> ServiceDescriptor {
            let mut d = self.inner.describe();
            d.capabilities.insert(cap::ACTION_SUBMIT.into());
            d.capabilities.insert(cap::ACTION_STATUS.into());
            d
        }
        fn get_frontier(&self, scope: &str) -> Result<Frontier> {
            self.inner.get_frontier(scope)
        }
        fn query_at(&self, f: Option<&Frontier>, q: &Value, o: &Observer) -> Result<ProjectionPage> {
            if let Ok(Some(SharedQuery::EntitiesOfType { entity_type })) = SharedQuery::try_from_value(q) {
                if entity_type == "place" {
                    return Ok(ProjectionPage {
                        frontier: self.inner.frontier(),
                        items: vec![Value::map([("id", s("place:hall")), ("entity_type", s("place"))])],
                    });
                }
            }
            self.inner.query_at(f, q, o)
        }
        fn read_events(&self, scope: &str, after: Cursor, through: Option<Cursor>, filter: &nexus::EventFilter, o: &Observer, limit: usize) -> Result<nexus::provider::EventPage> {
            self.inner.read_events(scope, after, through, filter, o, limit)
        }
        fn submit(&mut self, intent: &Intent) -> Result<nexus::Receipt> {
            self.submitted.push(intent.clone());
            Ok(nexus::Receipt::new(&intent.operation_id, Status::Queued))
        }
        fn status(&self, operation_id: &str) -> Result<nexus::Receipt> {
            Ok(nexus::Receipt::new(operation_id, Status::Queued))
        }
    }

    impl Advance for QueuingWorld {
        fn advance_to(&mut self, target: Tick, budget: usize) -> Result<Frontier> {
            self.inner.advance_to(target, budget)
        }
    }

    let mut g = GraphDef::new("example:trial", 1);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    let mut witness = RoleDef::dynamic("example:witness", "individual");
    witness.hold = Some(omen::schema::RoleHold { refuses: vec!["example:leave".into()], reason: "summoned".into() });
    g.add_role(witness);
    let mut venue = RoleDef::dynamic("example:venue", "place");
    venue.mode = omen::schema::RoleMode::Fixed("place:hall".into());
    venue.require_available = false;
    g.add_role(venue);

    let mut act = NodeDef::new("example:act", "arc", NodeKind::WorldAction);
    act.roles = vec!["example:witness".into(), "example:venue".into()];
    act.failure_policy = omen::schema::FailurePolicy::Retry { max_attempts: 2 };
    act.start_effects = vec![
        NarrativeEffect::RequestWorldAction {
            action_type: "example:testify".into(),
            actor_role: Some("example:witness".into()),
            parameters: Value::map([("under_oath", true.into())]),
        },
        NarrativeEffect::RequestHostTask {
            task_type: "example:prompt".into(),
            parameters: Value::map([("line", s("state your name"))]),
        },
        NarrativeEffect::RequestDisclosure {
            audience_id: "audience:court".into(),
            content_ref: "example:brief".into(),
            parameters: Value::map([("sealed", false.into())]),
        },
    ];
    act.outcomes = vec![OutcomeDef { id: "done".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    g.add_node(act);

    let mut unscoped = NodeDef::new("example:unscoped", "arc", NodeKind::WorldAction);
    unscoped.start_effects = vec![NarrativeEffect::RequestWorldAction {
        action_type: "example:record".into(),
        actor_role: None,
        parameters: Value::map([]),
    }];
    unscoped.outcomes = vec![OutcomeDef { id: "done".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    g.add_node(unscoped);

    let mut pack = ContentPack::new("example:spec16", "1");
    pack.add_graph(g);

    // Emit two events before tick 1 so world cursor (2) differs from Frontier.revision ("r1").
    let mut world = QueuingWorld { inner: TinyWorld::new(), submitted: Vec::new() };
    world.inner.emit("example:note", "individual:7");
    world.inner.emit("example:note", "individual:7");

    let mut dom = OmenDomain::create_domain(DomainConfig::new("d9", "tiny:world", 1), pack.clone(), &caps()).unwrap();
    dom.instantiate_graph("example:trial", Default::default(), "start:1").unwrap();
    let obs = Observer::unrestricted("coord");
    let slots = Slots { clock: "host:clock".into(), world: Some("tiny:world".into()), narrative: Some("omen:d9".into()), ..Slots::default() };
    let mut comp = Composition::new("sess:spec16", &slots, &[&world]).unwrap();
    comp.assign_execution_authority("example:testify", Some("individual:7"), "example:trial").unwrap();

    let rep = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 1, 100).unwrap();
    assert_eq!(world.inner.frontier().revision.0, "r1");
    assert_eq!(world.inner.frontier().cursor, 2);
    assert_eq!(rep.routed_requests.len(), 3, "place_hold, testify, and record are routed to the world: {:?}", rep.routed_requests);
    assert!(rep.routed_requests.iter().all(|r| r.get("outcome").and_then(Value::as_str) == Some("queued")), "{:?}", rep.routed_requests);
    nexus::conformance::check_pending_requests(&dom).expect("pending requests conform to NEXUS PendingRequest");

    let pending = NarrativeRunner::pending_requests(&dom);
    assert_eq!(pending.len(), 5, "3 world + 1 host + 1 disclosure: {pending:?}");
    let by_action = |action: &str| pending.iter().find(|r| r.get("action_type").and_then(Value::as_str) == Some(action)).unwrap_or_else(|| panic!("{action} missing from {pending:?}"));

    let venue_ref = Value::map([
        ("role_id", s("example:venue")),
        ("provider_id", s("tiny:world")),
        ("world_id", s("tiny:world")),
        ("entity_type", s("place")),
        ("entity_id", s("place:hall")),
    ]);
    let witness_ref = Value::map([
        ("role_id", s("example:witness")),
        ("provider_id", s("tiny:world")),
        ("world_id", s("tiny:world")),
        ("entity_type", s("individual")),
        ("entity_id", s("individual:7")),
    ]);
    let both_refs = Value::List(vec![venue_ref.clone(), witness_ref.clone()]);

    let testify = by_action("example:testify");
    assert_eq!(testify.get("schema_version"), Some(&Value::Int(1)));
    assert_eq!(testify.get("expected_provider_revision"), Some(&s("r1")), "world request carries the provider's Frontier.revision, not cursor");
    assert_eq!(testify.get("binding_references"), Some(&both_refs), "roles ordered canonically with each role's entity_type");

    // Typed outbox record matches the pending-request contract record.
    let typed_testify = dom.read_pending_requests(Some("world")).into_iter().find(|r| r.action_type == "example:testify").unwrap();
    assert_eq!(typed_testify.schema_version, omen::REQUEST_SCHEMA_VERSION);
    assert_eq!(typed_testify.expected_provider_revision.as_deref(), Some("r1"));
    assert_eq!(
        typed_testify.binding_references,
        vec![
            omen::BindingReference {
                role_id: "example:venue".into(),
                provider_id: "tiny:world".into(),
                world_id: "tiny:world".into(),
                entity_type: "place".into(),
                entity_id: "place:hall".into(),
            },
            omen::BindingReference {
                role_id: "example:witness".into(),
                provider_id: "tiny:world".into(),
                world_id: "tiny:world".into(),
                entity_type: "individual".into(),
                entity_id: "individual:7".into(),
            },
        ]
    );

    let hold = by_action("core:place_hold");
    assert_eq!(hold.get("schema_version"), Some(&Value::Int(1)));
    assert_eq!(hold.get("expected_provider_revision"), Some(&s("r1")));
    assert_eq!(hold.get("binding_references"), Some(&Value::List(vec![witness_ref.clone()])));

    let record = by_action("example:record");
    assert_eq!(record.get("schema_version"), Some(&Value::Int(1)));
    assert_eq!(record.get("expected_provider_revision"), Some(&s("r1")));
    assert_eq!(record.get("binding_references"), Some(&Value::List(vec![])), "a node with no roles has an empty binding_references list");

    let host_task = by_action("example:prompt");
    assert_eq!(host_task.get("schema_version"), Some(&Value::Int(1)));
    assert_eq!(host_task.get("expected_provider_revision"), Some(&Value::Null), "provider revision is not applicable to host tasks");
    assert_eq!(host_task.get("binding_references"), Some(&both_refs));

    let disclose = by_action("core:disclose");
    assert_eq!(disclose.get("schema_version"), Some(&Value::Int(1)));
    assert_eq!(disclose.get("expected_provider_revision"), Some(&Value::Null), "provider revision is not applicable to disclosures");
    assert_eq!(disclose.get("binding_references"), Some(&both_refs));

    // Advance world to revision "r2" and fail testify attempt 1 -> retry creates attempt 2 carrying "r2".
    comp.step_tick(&mut world, None, Some(&mut dom), &obs, 2, 100).unwrap();
    assert_eq!(world.inner.frontier().revision.0, "r2");
    let first_id = testify.get("request_id").and_then(Value::as_str).unwrap().to_string();
    NarrativeRunner::submit_narrative_input(
        &mut dom,
        "fail:testify:1",
        "core:record_task_result",
        Value::map([("request_id", s(&first_id)), ("status", s("failed"))]),
    )
    .unwrap();
    let after_retry = NarrativeRunner::pending_requests(&dom);
    let retried = after_retry.iter().find(|r| r.get("action_type").and_then(Value::as_str) == Some("example:testify")).unwrap();
    assert_ne!(retried.get("request_id").and_then(Value::as_str), Some(first_id.as_str()));
    assert_eq!(retried.get("attempt"), Some(&Value::Int(2)));
    assert_eq!(retried.get("schema_version"), Some(&Value::Int(1)));
    assert_eq!(retried.get("expected_provider_revision"), Some(&s("r2")));
    assert_eq!(retried.get("binding_references"), Some(&Value::List(vec![venue_ref.clone(), witness_ref.clone()])));
    nexus::conformance::check_pending_requests(&dom).unwrap();

    // Checkpoint and restore preserve all spec 16 fields identically.
    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("d9", "tiny:world", 1), pack.clone(), &caps()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.state_hash(), dom.state_hash());
    assert_eq!(NarrativeRunner::pending_requests(&restored), after_retry);
    assert_eq!(restored.read_pending_requests(None), dom.read_pending_requests(None));

    // A checkpoint written before these fields existed restores cleanly with defaults.
    let Value::Map(mut body) = cp.get("body").cloned().unwrap() else { panic!("body") };
    let Value::Map(mut state) = body.get("state").cloned().unwrap() else { panic!("state") };
    state.remove("world_revision");
    if let Some(Value::Map(outbox)) = state.get_mut("outbox") {
        for req in outbox.values_mut() {
            if let Value::Map(m) = req {
                m.remove("binding_references");
                m.remove("schema_version");
                m.remove("expected_provider_revision");
            }
        }
    }
    let stripped_state = Value::Map(state);
    body.insert("state_hash".into(), nexus::json::hash(&stripped_state).into());
    body.insert("state".into(), stripped_state);
    let legacy_body = Value::Map(body);
    let legacy_cp = Value::map([("body", legacy_body.clone()), ("checksum", nexus::json::hash(&legacy_body).into())]);
    let mut legacy = OmenDomain::create_domain(DomainConfig::new("d9", "tiny:world", 1), pack.clone(), &caps()).unwrap();
    legacy.restore_checkpoint(&legacy_cp).unwrap();
    let legacy_pending = NarrativeRunner::pending_requests(&legacy);
    let legacy_req = legacy_pending.iter().find(|r| r.get("action_type").and_then(Value::as_str) == Some("example:testify")).unwrap();
    assert_eq!(legacy_req.get("schema_version"), Some(&Value::Int(1)));
    assert_eq!(legacy_req.get("binding_references"), Some(&Value::List(vec![])));
    assert_eq!(legacy_req.get("expected_provider_revision"), Some(&Value::Null));

    // Standalone ReferenceNarrativeWorld: provider_revision defaults to r<revision>, provider_id to world_id.
    let mut ref_world = ReferenceNarrativeWorld::new("ref:world");
    ref_world.add_entity("person:a", "individual", true);
    ref_world.add_entity("person:b", "individual", true);
    ref_world.add_entity("place:hall", "place", true);
    assert_eq!(ref_world.revision(), 3);
    let mut standalone = OmenDomain::create_domain(DomainConfig::new("d9s", "ref:world", 1), pack, &ref_world.capabilities()).unwrap();
    standalone.instantiate_graph("example:trial", Default::default(), "start:s").unwrap();
    standalone.process_epoch(&ref_world, 100).unwrap();
    let sp = NarrativeRunner::pending_requests(&standalone);
    let st = sp.iter().find(|r| r.get("action_type").and_then(Value::as_str) == Some("example:testify")).unwrap();
    assert_eq!(st.get("schema_version"), Some(&Value::Int(1)));
    assert_eq!(st.get("expected_provider_revision"), Some(&s("r3")));
    assert_eq!(
        st.get("binding_references"),
        Some(&Value::List(vec![
            Value::map([
                ("role_id", s("example:venue")),
                ("provider_id", s("ref:world")),
                ("world_id", s("ref:world")),
                ("entity_type", s("place")),
                ("entity_id", s("place:hall")),
            ]),
            Value::map([
                ("role_id", s("example:witness")),
                ("provider_id", s("ref:world")),
                ("world_id", s("ref:world")),
                ("entity_type", s("individual")),
                ("entity_id", s("person:a")),
            ]),
        ]))
    );
}

#[test]
fn om_r03_t2_indexed_and_reference_processing_match_through_provider_view_and_narrative_runner() {
    use omen::provider::ReferenceNarrativeWorld;
    use std::collections::BTreeMap;
    struct RefProv {
        w: ReferenceNarrativeWorld,
    }
    impl Provider for RefProv {
        fn describe(&self) -> ServiceDescriptor {
            let mut d = ServiceDescriptor::new(self.w.world_id(), "ref", "1");
            d.capabilities = self.w.capabilities();
            d
        }
        fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
            Ok(Frontier { revision: Revision(format!("r{}", self.w.revision())), cursor: self.w.cursor(), tick: self.w.tick() })
        }
        fn query_at(&self, _f: Option<&Frontier>, q: &Value, _o: &Observer) -> Result<ProjectionPage> {
            let items = match SharedQuery::try_from_value(q)? {
                Some(SharedQuery::EntitiesOfType { entity_type }) => {
                    self.w.entities_of_type(&entity_type).into_iter().map(|id| Value::map([("id", s(&id))])).collect()
                }
                Some(SharedQuery::EntityAvailable { entity_id }) => {
                    self.w.entity_available(&entity_id).map(|a| Value::map([("available", a.into())])).into_iter().collect()
                }
                Some(SharedQuery::ObserverKnows { observer_id, predicate }) => {
                    self.w.observer_knows(&observer_id, &predicate).map(|k| Value::map([("knows", k.into())])).into_iter().collect()
                }
                _ => vec![],
            };
            Ok(ProjectionPage { frontier: self.get_frontier("world")?, items })
        }
        fn read_events(&self, _scope: &str, after: Cursor, through: Option<Cursor>, _f: &nexus::EventFilter, _o: &Observer, limit: usize) -> Result<nexus::provider::EventPage> {
            let mut evs: Vec<Event> = self.w.events_since(after).into_iter().filter(|e| through.map_or(true, |t| e.sequence <= t)).collect();
            evs.truncate(limit);
            let next_cursor = evs.last().map_or(after, |e| e.sequence);
            Ok(nexus::provider::EventPage { events: evs, next_cursor, frontier: self.get_frontier("world")? })
        }
        fn submit(&mut self, _i: &Intent) -> Result<nexus::Receipt> {
            Err(nexus::NexusError::new(nexus::ErrorCode::Unsupported, "read-only"))
        }
        fn status(&self, _id: &str) -> Result<nexus::Receipt> {
            Err(nexus::NexusError::new(nexus::ErrorCode::UnknownReference, "none"))
        }
    }

    let mut g = GraphDef::new("example:pv_equiv", 1);
    let mut fixed = RoleDef::dynamic("example:envoy", "envoy");
    fixed.mode = omen::RoleMode::Fixed("p:envoy".into());
    fixed.require_available = false;
    fixed.required_fact = Some("example:codeword".into());
    g.add_role(fixed);

    let mut ctx = RoleDef::dynamic("example:target", "person");
    ctx.mode = omen::RoleMode::Context("subject".into());
    ctx.require_available = false;
    g.add_role(ctx);

    let mut n1 = NodeDef::new("example:deliver", "arc", NodeKind::Observe);
    n1.roles = vec!["example:envoy".into(), "example:target".into()];
    n1.eligibility = CondExpr::EventMatched {
        event_type: "example:dispatch".into(),
        scope: omen::EventScope::Role,
        role_id: Some("example:target".into()),
        payload_equals: BTreeMap::from([("urgent".into(), Value::Bool(true))]),
        consume: Some("example:deliver_scope".into()),
    };
    n1.repeat = omen::RepeatPolicy { max_count: 3, ..Default::default() };
    n1.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(n1);
    g.completion_condition = CondExpr::Lit(TriBool::False);

    let mut pack = ContentPack::new("example:pv_pack", "1");
    pack.add_graph(g);

    let mut wp = RefProv { w: ReferenceNarrativeWorld::new("w:pv") };
    wp.w.add_entity("p:target", "person", true);
    let make = |indexed: bool| {
        let mut cfg = DomainConfig::new("dom:pv", "w:pv", 1);
        cfg.indexed_routing = indexed;
        let mut d = OmenDomain::create_domain(cfg, pack.clone(), &wp.w.capabilities()).unwrap();
        d.instantiate_graph("example:pv_equiv", BTreeMap::from([("subject".into(), s("p:target"))]), "cmd:start").unwrap();
        d
    };
    let mut indexed = make(true);
    let mut reference = make(false);
    let obs = Observer::unrestricted("omen");

    // Tick 1: dispatch event arrives, but p:envoy does not exist and lacks codeword.
    wp.w.advance_tick(1);
    wp.w.emit_event_with("example:dispatch", None, vec!["p:target".into()], Value::map([("urgent", true.into())]));
    let r_i = NarrativeRunner::run_epoch(&mut indexed, &wp, &obs, 10).unwrap();
    let r_f = NarrativeRunner::run_epoch(&mut reference, &wp, &obs, 10).unwrap();
    assert_eq!(r_i, r_f);
    assert_eq!(indexed.state_hash(), reference.state_hash());
    assert_eq!(r_f.get("occurrences_selected"), Some(&Value::Int(0)));

    // Tick 2: p:envoy added with no event and still lacks codeword -> still 0 selections on both.
    wp.w.advance_tick(1);
    wp.w.add_entity("p:envoy", "envoy", false);
    let r_i = NarrativeRunner::run_epoch(&mut indexed, &wp, &obs, 10).unwrap();
    let r_f = NarrativeRunner::run_epoch(&mut reference, &wp, &obs, 10).unwrap();
    assert_eq!(r_i, r_f);
    assert_eq!(indexed.state_hash(), reference.state_hash());
    assert_eq!(r_f.get("occurrences_selected"), Some(&Value::Int(0)));

    // Tick 3: codeword belief granted with NO event -> BOTH indexed and full scan select example:deliver and consume the event once!
    wp.w.advance_tick(1);
    wp.w.set_belief("p:envoy", "example:codeword", true);
    let r_i = NarrativeRunner::run_epoch(&mut indexed, &wp, &obs, 10).unwrap();
    let r_f = NarrativeRunner::run_epoch(&mut reference, &wp, &obs, 10).unwrap();
    assert_eq!(r_i, r_f);
    assert_eq!(indexed.state_hash(), reference.state_hash());
    assert_eq!(indexed.journal, reference.journal);
    assert_eq!(r_f.get("occurrences_selected"), Some(&Value::Int(1)));

    // Tick 4: consumed event is NOT re-consumed on either path.
    wp.w.advance_tick(1);
    let r_i = NarrativeRunner::run_epoch(&mut indexed, &wp, &obs, 10).unwrap();
    let r_f = NarrativeRunner::run_epoch(&mut reference, &wp, &obs, 10).unwrap();
    assert_eq!(r_i, r_f);
    assert_eq!(indexed.state_hash(), reference.state_hash());
    assert_eq!(r_f.get("occurrences_selected"), Some(&Value::Int(0)));
}

#[test]
fn om_r03_t1_provider_view_resumes_unfinished_epoch_at_old_frontier_and_falls_back_with_reason_and_no_duplicates() {
    use std::collections::BTreeMap;

    struct HistoricalProvider {
        world_id: String,
        tick: Tick,
        rev: u64,
        events: Vec<Event>,
        facts: BTreeMap<String, Value>,
        snapshots: BTreeMap<String, (Tick, u64, BTreeMap<String, Value>)>,
        retain_history: bool,
        historical_queries_seen: std::cell::Cell<usize>,
    }

    impl HistoricalProvider {
        fn new(id: &str, retain_history: bool) -> Self {
            HistoricalProvider {
                world_id: id.into(),
                tick: 0,
                rev: 0,
                events: Vec::new(),
                facts: BTreeMap::new(),
                snapshots: BTreeMap::new(),
                retain_history,
                historical_queries_seen: std::cell::Cell::new(0),
            }
        }
        fn commit_snapshot(&mut self) {
            let f = self.frontier();
            self.snapshots.insert(f.revision.0.clone(), (f.tick, f.cursor, self.facts.clone()));
        }
        fn frontier(&self) -> Frontier {
            Frontier { revision: Revision(format!("r{}", self.rev)), cursor: self.events.last().map_or(0, |e| e.sequence), tick: self.tick }
        }
        fn emit(&mut self, ty: &str) {
            self.rev += 1;
            let seq = self.events.len() as u64 + 1;
            self.events.push(Event {
                event_id: format!("{}:ev:{seq}", self.world_id),
                source: self.world_id.clone(),
                sequence: seq,
                tick: self.tick,
                event_type: ty.into(),
                actor_id: None,
                subject_ids: vec![],
                payload: Value::map([]),
                cause_event_ids: vec![],
                correlation_id: None,
                visibility: nexus::provider::PUBLIC_POLICY.into(),
                schema_version: 1,
            });
        }
    }

    impl Provider for HistoricalProvider {
        fn describe(&self) -> ServiceDescriptor {
            let mut d = ServiceDescriptor::new(&self.world_id, "hist_world", "1");
            d.capabilities = [cap::STATE_QUERY, cap::HISTORY_READ, cap::ACTION_SUBMIT, cap::PRESENTATION_DISCLOSE]
                .iter()
                .map(|x| x.to_string())
                .collect();
            d
        }
        fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
            Ok(self.frontier())
        }
        fn query_at(&self, frontier: Option<&Frontier>, q: &Value, _o: &Observer) -> Result<ProjectionPage> {
            let (f, facts) = match frontier {
                None => (self.frontier(), &self.facts),
                Some(req_f) if *req_f == self.frontier() => (req_f.clone(), &self.facts),
                Some(req_f) => {
                    if !self.retain_history {
                        return Err(nexus::NexusError::new(nexus::ErrorCode::StaleCursor, "historical snapshot expired"));
                    }
                    let Some((_, _, snap_facts)) = self.snapshots.get(&req_f.revision.0) else {
                        return Err(nexus::NexusError::new(nexus::ErrorCode::StaleCursor, "unknown historical revision"));
                    };
                    self.historical_queries_seen.set(self.historical_queries_seen.get() + 1);
                    (req_f.clone(), snap_facts)
                }
            };
            let items = match SharedQuery::try_from_value(q)? {
                Some(SharedQuery::WorldFact { predicate, .. }) => {
                    facts.get(&predicate).map(|v| Value::map([("value", v.clone())])).into_iter().collect()
                }
                _ => vec![],
            };
            Ok(ProjectionPage { frontier: f, items })
        }
        fn read_events(&self, _scope: &str, after: Cursor, through: Option<Cursor>, _f: &nexus::EventFilter, _o: &Observer, limit: usize) -> Result<nexus::provider::EventPage> {
            let mut evs: Vec<Event> = self.events.iter().filter(|e| e.sequence > after && through.map_or(true, |t| e.sequence <= t)).cloned().collect();
            evs.truncate(limit);
            let next_cursor = evs.last().map_or(after, |e| e.sequence);
            Ok(nexus::provider::EventPage { events: evs, next_cursor, frontier: self.frontier() })
        }
        fn submit(&mut self, _i: &Intent) -> Result<nexus::Receipt> {
            Err(nexus::NexusError::new(nexus::ErrorCode::Unsupported, "read-only"))
        }
        fn status(&self, _id: &str) -> Result<nexus::Receipt> {
            Err(nexus::NexusError::new(nexus::ErrorCode::UnknownReference, "none"))
        }
    }

    let pack_json = r#"{
        "pack_id": "t:cont",
        "schema_version": 2,
        "graphs": {
            "t:g": {
                "activation_triggers": [{"id": "t:trig", "event_type": "t:go"}],
                "nodes": [
                    {"id": "t:early_a", "priority": 20, "eligibility": {"op": "fact_equals", "key": "t:phase", "value": "early"},
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:early_b", "priority": 10, "eligibility": {"op": "fact_equals", "key": "t:phase", "value": "early"},
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:late_c", "priority": 5, "eligibility": {"op": "fact_equals", "key": "t:phase", "value": "late"},
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            }
        }
    }"#;
    let pack = omen::load::content_pack(&nexus::json::parse(pack_json).unwrap()).unwrap();
    let obs = Observer::unrestricted("omen");

    // Path 1: Provider supports historical query_at(Some(&old_frontier), ...) -> §19.1 resumes tick 1 BEFORE tick 2!
    let mut prov = HistoricalProvider::new("w:hist", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:hist", "w:hist", 1), pack.clone(), &prov.describe().capabilities).unwrap();
    prov.tick = 1;
    prov.facts.insert("t:phase".into(), s("early"));
    prov.emit("t:go");
    prov.commit_snapshot();

    // Budget = 1: trigger activates instance and selects only t:early_a, leaving t:early_b with continuation at tick 1.
    let r1 = NarrativeRunner::run_epoch(&mut dom, &prov, &obs, 1).unwrap();
    assert_eq!(r1.get("work_limit_reached"), Some(&Value::Bool(true)));
    assert!(r1.get("continuation").and_then(Value::as_str).is_some());
    assert_eq!(dom.instances.len(), 1);
    let inst = dom.instances.keys().next().unwrap().clone();
    assert_eq!(dom.instances[&inst].occurrences.len(), 1);

    // Advance provider to tick 2 with phase = "late".
    prov.tick = 2;
    prov.rev += 1;
    prov.facts.insert("t:phase".into(), s("late"));
    prov.commit_snapshot();

    // Call run_epoch at tick 2 with budget = 10: must resume tick 1 at old frontier (selecting t:early_b at tick 1!)
    // BEFORE processing tick 2 (selecting t:late_c at tick 2!), with zero duplicate instances or occurrences!
    let r2 = NarrativeRunner::run_epoch(&mut dom, &prov, &obs, 10).unwrap();
    assert_eq!(r2.get("work_limit_reached"), Some(&Value::Bool(false)));
    assert!(prov.historical_queries_seen.get() > 0, "ProviderView must have queried the historical frontier via query_at(Some(&old_frontier))");
    assert!(dom.journal.iter().any(|e| e.event_type == "epoch.resumed"), "unfinished epoch must resume at old frontier");
    assert!(dom.journal.iter().all(|e| e.event_type != "epoch.restarted"), "must not restart when provider serves old frontier");
    assert_eq!(dom.instances.len(), 1, "no duplicate activation across resume");
    let occs: BTreeMap<String, Tick> = dom.instances[&inst].occurrences.values().map(|o| (o.node_id.clone(), o.selected_tick)).collect();
    assert_eq!(dom.instances[&inst].occurrences.len(), 3, "exact 3 occurrences, zero duplicates");
    assert_eq!(occs.get("t:early_a"), Some(&1));
    assert_eq!(occs.get("t:early_b"), Some(&1), "t:early_b must have been resumed against tick 1's frontier!");
    assert_eq!(occs.get("t:late_c"), Some(&2), "t:late_c selected at tick 2 after tick 1 finished");
    dom.check_invariants().unwrap();

    // Path 2: Provider expired historical snapshot (STALE_CURSOR) -> §20 fallback restarts at tick 2 with recorded reason and zero duplicates!
    let mut prov2 = HistoricalProvider::new("w:hist", false);
    let mut dom2 = OmenDomain::create_domain(DomainConfig::new("d:hist", "w:hist", 1), pack, &prov2.describe().capabilities).unwrap();
    prov2.tick = 1;
    prov2.facts.insert("t:phase".into(), s("early"));
    prov2.emit("t:go");
    prov2.commit_snapshot();
    NarrativeRunner::run_epoch(&mut dom2, &prov2, &obs, 1).unwrap();
    prov2.tick = 2;
    prov2.rev += 1;
    prov2.facts.insert("t:phase".into(), s("late"));
    prov2.commit_snapshot();
    let r2b = NarrativeRunner::run_epoch(&mut dom2, &prov2, &obs, 10).unwrap();
    assert_eq!(r2b.get("work_limit_reached"), Some(&Value::Bool(false)));
    let restarted: Vec<&Value> = dom2.journal.iter().filter(|e| e.event_type == "epoch.restarted").map(|e| &e.payload).collect();
    assert_eq!(restarted.len(), 1, "expired snapshot must record epoch.restarted");
    assert_eq!(restarted[0].get("reason").and_then(Value::as_str), Some("STALE_CURSOR"), "reason must record STALE_CURSOR: {:?}", restarted[0]);
    assert_eq!(dom2.instances.len(), 1, "no duplicate activation on restart");
    let inst2 = dom2.instances.keys().next().unwrap().clone();
    let nodes2: Vec<&str> = dom2.instances[&inst2].occurrences.values().map(|o| o.node_id.as_str()).collect();
    assert_eq!(nodes2.len(), 2, "only t:early_a (tick 1) and t:late_c (tick 2), zero duplicates: {nodes2:?}");
    assert!(nodes2.contains(&"t:early_a") && nodes2.contains(&"t:late_c") && !nodes2.contains(&"t:early_b"));
    dom2.check_invariants().unwrap();
}
