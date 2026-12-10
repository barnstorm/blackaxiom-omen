//! The ten invariants of spec 30.1, each checked, each shown to catch the state that breaks it. "Check these
//! invariants after every committed transaction in development and test builds."
//!
//! Every test starts from a domain that a real run left valid (`run`), breaks one invariant in its records, and
//! asserts that `check_invariants` refuses it and names the invariant. Invariant 10 is about the world, which the
//! domain holds only during an epoch or a query: it is checked there.

use nexus::{Event, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, ObligationStatus, OccurrenceStatus, OmenDomain};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

const GRAPH: &str = r#"{"pack_id": "t:pack", "graphs": {"t:g": {
    "roles": [{"id": "t:clerk", "entity_type": "person", "mode": "dynamic"},
              {"id": "t:pair", "entity_type": "person", "mode": "collective", "min_cardinality": 2, "max_cardinality": 2},
              {"id": "t:judge", "entity_type": "person", "mode": "fixed", "entity": "p:9", "replacement_allowed": false}],
    "nodes": [
        {"id": "t:open", "roles": ["t:clerk", "t:judge"], "outcomes": [{"id": "opened", "when": {"op": "lit", "value": "true"},
            "effects": [{"type": "establish_assertion", "proposition": "t:case_open"}]}]},
        {"id": "t:ask", "kind": "world_action", "roles": ["t:pair"], "exclusion_keys": ["t:k"],
            "start_effects": [{"type": "request_world_action", "action": "t:summon"}],
            "outcomes": [{"id": "came", "when": {"op": "request_result_is", "value": "completed"}}]},
        {"id": "t:tell", "kind": "disclose", "start_effects": [{"type": "request_disclosure", "audience": "a:all", "content": "t:news"}],
            "outcomes": [{"id": "told", "when": {"op": "request_result_is", "value": "completed"}}]},
        {"id": "t:settle", "eligibility": {"op": "disclosed", "audience": "a:all", "content": "t:news"},
            "outcomes": [{"id": "settled", "when": {"op": "lit", "value": "true"},
                "effects": [{"type": "dispose_obligation", "obligation": "t:duty", "disposition": "done", "status": "fulfilled"}]}]}
    ],
    "obligations": [{"id": "t:duty", "open_on": "t:open", "permitted_dispositions": ["done"], "deadline_ticks": 50}],
    "completion_condition": {"op": "lit", "value": "false"}
}}}"#;

fn world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("w");
    for p in ["p:1", "p:2", "p:3", "p:9"] {
        w.add_entity(p, "person", true);
    }
    w
}

/// A domain after a run that selected, asked, disclosed, acknowledged, disposed and resolved: every kind of record.
fn run() -> (OmenDomain, ReferenceNarrativeWorld, String) {
    let pack = load::content_pack(&nexus::json::parse(GRAPH).unwrap()).unwrap();
    let w = world();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let disclose = dom.read_pending_requests(Some("disclosure"))[0].request_id.clone();
    dom.submit_input("cmd:ack", "core:acknowledge_disclosure", None, Value::map([("request_id", disclose.as_str().into())])).unwrap();
    dom.process_epoch(&w, 10).unwrap();
    dom.submit_input("cmd:swap", "core:replace_binding", None, Value::map([("instance_id", inst.as_str().into()), ("role_id", "t:clerk".into()), ("entity_id", "p:3".into()), ("cause", "transfer".into())])).unwrap();
    // The run left each kind of record the invariants speak of.
    let i = &dom.instances[&inst];
    assert!(i.occurrences.values().any(|o| o.status == OccurrenceStatus::Resolved));
    assert!(i.occurrences.values().any(|o| o.status == OccurrenceStatus::Active && !o.request_ids.is_empty()));
    assert!(i.obligations.values().any(|o| o.status == ObligationStatus::Fulfilled));
    assert!(!i.assertions.is_empty() && !i.disclosures.is_empty() && !dom.reservations.is_empty());
    assert_eq!(i.bindings["t:clerk"].replacement_history.len(), 1);
    dom.check_invariants().expect("a real run leaves every invariant holding");
    (dom, w, inst)
}

fn refused(dom: &OmenDomain, invariant: u32) {
    let err = dom.check_invariants().expect_err("the broken state is refused");
    assert!(err.message.starts_with(&format!("invariant {invariant}:")), "expected invariant {invariant}, got: {}", err.message);
}

fn occ_of<'a>(dom: &'a mut OmenDomain, inst: &str, node: &str) -> &'a mut omen::Occurrence {
    dom.instances.get_mut(inst).unwrap().occurrences.values_mut().find(|o| o.node_id == node).unwrap()
}

#[test]
fn invariant_1_every_runtime_reference_resolves() {
    let (mut dom, _, inst) = run();
    occ_of(&mut dom, &inst, "t:open").node_id = "t:gone".into();
    refused(&dom, 1);
    let (mut dom, _, inst) = run();
    dom.instances.get_mut(&inst).unwrap().obligations.values_mut().next().unwrap().definition_id = "t:no_such_duty".into();
    refused(&dom, 1);
    let (mut dom, _, _) = run();
    dom.outbox.values_mut().next().unwrap().instance_id = "instance:404".into();
    refused(&dom, 1);
}

#[test]
fn invariant_2_every_terminal_occurrence_has_exactly_one_terminal_outcome_or_disposition() {
    let (mut dom, _, inst) = run();
    occ_of(&mut dom, &inst, "t:open").outcome_id = None;
    refused(&dom, 2);
    let (mut dom, _, inst) = run();
    occ_of(&mut dom, &inst, "t:open").outcome_id = Some("t:not_an_outcome".into());
    refused(&dom, 2);
    // An occurrence still in flight has no outcome yet.
    let (mut dom, _, inst) = run();
    occ_of(&mut dom, &inst, "t:ask").outcome_id = Some("came".into());
    refused(&dom, 2);
}

#[test]
fn invariant_3_every_active_reservation_has_an_authorized_owner() {
    let (mut dom, _, inst) = run();
    let ask = occ_of(&mut dom, &inst, "t:ask").occurrence_id.clone();
    // The owner ended without releasing its key.
    occ_of(&mut dom, &inst, "t:ask").status = OccurrenceStatus::Expired;
    refused(&dom, 3);
    // An occurrence holds a key it never reserved.
    let (mut dom, _, _) = run();
    dom.reservations.insert("t:other_key".into(), ask);
    refused(&dom, 3);
}

#[test]
fn invariant_4_every_committed_request_has_one_correlation_record_and_one_immutable_payload_hash() {
    let (mut dom, _, _) = run();
    let r = dom.outbox.values_mut().find(|r| r.target_adapter == "world").unwrap();
    r.parameters = Value::map([("changed", true.into())]);
    refused(&dom, 4);
    let (mut dom, _, _) = run();
    dom.outbox.values_mut().next().unwrap().correlation_id.clear();
    refused(&dom, 4);
    // Two occurrences claiming one request.
    let (mut dom, _, inst) = run();
    let req = occ_of(&mut dom, &inst, "t:ask").request_ids[0].clone();
    occ_of(&mut dom, &inst, "t:open").request_ids.push(req);
    refused(&dom, 4);
}

#[test]
fn invariant_5_no_required_obligation_is_unresolved_in_a_resolved_graph() {
    let (mut dom, _, inst) = run();
    let i = dom.instances.get_mut(&inst).unwrap();
    i.status = omen::InstanceStatus::Resolved;
    i.obligations.values_mut().next().unwrap().status = ObligationStatus::Open;
    refused(&dom, 5);
}

#[test]
fn invariant_6_event_sequences_increase_and_causal_references_form_no_cycle() {
    let (mut dom, _, _) = run();
    dom.journal.swap(1, 2);
    refused(&dom, 6);
    let (mut dom, _, _) = run();
    let last = dom.journal.last().unwrap().event_id.clone();
    dom.journal[0].cause_event_refs.push(last);
    refused(&dom, 6);
}

#[test]
fn invariant_7_every_saved_binding_satisfies_its_scope_and_replacement_history() {
    // The history does not lead to the binding.
    let (mut dom, _, inst) = run();
    dom.instances.get_mut(&inst).unwrap().bindings.get_mut("t:clerk").unwrap().entities = vec!["p:2".into()];
    refused(&dom, 7);
    // A role that forbids replacement has a replacement.
    let (mut dom, _, inst) = run();
    dom.instances.get_mut(&inst).unwrap().bindings.get_mut("t:judge").unwrap().replacement_history.push((vec!["p:9".into()], vec!["p:9".into()], "x".into(), 0));
    refused(&dom, 7);
    // A collective of two bound to one.
    let (mut dom, _, inst) = run();
    dom.instances.get_mut(&inst).unwrap().bindings.get_mut("t:pair").unwrap().entities.pop();
    refused(&dom, 7);
    // And the input that would make it so is refused before it changes anything.
    let (mut dom, _, inst) = run();
    let before = dom.state_hash();
    let err = dom
        .submit_input("cmd:x", "core:replace_binding", None, Value::map([("instance_id", inst.as_str().into()), ("role_id", "t:pair".into()), ("entity_id", "p:1".into())]))
        .unwrap_err();
    assert_eq!(err.code, nexus::ErrorCode::PreconditionFailed, "{}", err.message);
    assert_eq!(dom.state_hash(), before);
}

#[test]
fn invariant_8_narrative_state_changes_arise_from_authorized_commands_or_committed_effects() {
    // An assertion nothing established.
    let (mut dom, _, inst) = run();
    let mut a = dom.instances[&inst].assertions.values().next().unwrap().clone();
    a.assertion_id = "assertion:999".into();
    dom.instances.get_mut(&inst).unwrap().assertions.insert(a.assertion_id.clone(), a);
    refused(&dom, 8);
    // An obligation disposed of with no record of the disposal.
    let (mut dom, _, _) = run();
    dom.journal.retain(|e| e.event_type != "obligation.disposed");
    for (i, e) in dom.journal.iter_mut().enumerate() {
        e.sequence = i as u64 + 1;
        e.event_id = format!("cng:event:{}", e.sequence);
        e.cause_event_refs.clear();
    }
    let err = dom.check_invariants().unwrap_err();
    assert!(err.message.starts_with("invariant 8:"), "{}", err.message);
    // An occurrence nothing selected.
    let (mut dom, _, inst) = run();
    let mut o = dom.instances[&inst].occurrences.values().next().unwrap().clone();
    o.occurrence_id = "occurrence:999".into();
    o.request_ids.clear();
    o.exclusion_keys.clear();
    o.status = OccurrenceStatus::Active;
    o.outcome_id = None;
    dom.instances.get_mut(&inst).unwrap().occurrences.insert(o.occurrence_id.clone(), o);
    refused(&dom, 8);
}

#[test]
fn invariant_9_a_disclosure_record_has_a_matching_acknowledgment() {
    let (mut dom, _, inst) = run();
    dom.instances.get_mut(&inst).unwrap().disclosures[0].acknowledged = false;
    refused(&dom, 9);
    let (mut dom, _, inst) = run();
    dom.instances.get_mut(&inst).unwrap().disclosures[0].request_id = "request:404".into();
    refused(&dom, 9);
}

/// A world whose answers move its revision: a provider mutated through a query (spec 30.1 invariant 10).
struct LeakyWorld {
    inner: ReferenceNarrativeWorld,
    moved: Cell<u64>,
}

impl WorldView for LeakyWorld {
    fn world_id(&self) -> &str {
        self.inner.world_id()
    }
    fn tick(&self) -> i64 {
        self.inner.tick()
    }
    fn revision(&self) -> u64 {
        self.inner.revision() + self.moved.get()
    }
    fn cursor(&self) -> u64 {
        self.inner.cursor()
    }
    fn capabilities(&self) -> BTreeSet<String> {
        self.inner.capabilities()
    }
    fn entity_available(&self, e: &str) -> Option<bool> {
        self.moved.set(self.moved.get() + 1);
        self.inner.entity_available(e)
    }
    fn entity_attr(&self, e: &str, k: &str) -> Option<Value> {
        self.inner.entity_attr(e, k)
    }
    fn entities_of_type(&self, t: &str) -> Vec<String> {
        self.inner.entities_of_type(t)
    }
    fn relationship(&self, a: &str, b: &str, d: &str) -> Option<i64> {
        self.inner.relationship(a, b, d)
    }
    fn observer_knows(&self, o: &str, f: &str) -> Option<bool> {
        self.inner.observer_knows(o, f)
    }
    fn fact(&self, k: &str) -> Option<Value> {
        self.inner.fact(k)
    }
    fn events_since(&self, c: u64) -> Vec<Event> {
        self.inner.events_since(c)
    }
}

#[test]
fn invariant_10_no_provider_mutation_occurs_through_a_query_or_an_evaluator() {
    let pack = load::content_pack(&nexus::json::parse(GRAPH).unwrap()).unwrap();
    let w = LeakyWorld { inner: world(), moved: Cell::new(0) };
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    // Explaining a node evaluates its roles, which asks the world whether each is available.
    let err = dom.explain_candidate(&inst, "t:open", &w).unwrap_err();
    assert!(err.message.starts_with("invariant 10:"), "{}", err.message);
    let err = dom.process_epoch(&w, 10).unwrap_err();
    assert!(err.message.starts_with("invariant 10:"), "{}", err.message);
    // The same content with a world that does not move passes.
    let (dom, w, inst) = run();
    dom.explain_candidate(&inst, "t:settle", &w).unwrap();
}

#[test]
fn in_a_test_build_the_invariants_are_checked_after_every_committed_transaction() {
    // An input commits a transaction; with the state already broken, the check after it refuses to report success.
    let (mut dom, w, inst) = run();
    occ_of(&mut dom, &inst, "t:open").outcome_id = None;
    let err = dom.submit_input("cmd:later", "core:suspend_instance", None, Value::map([("instance_id", inst.as_str().into())])).unwrap_err();
    assert!(err.message.starts_with("invariant 2:"), "{}", err.message);
    let (mut dom, _, inst) = run();
    occ_of(&mut dom, &inst, "t:open").outcome_id = None;
    let err = dom.process_epoch(&w, 10).unwrap_err();
    assert!(err.message.starts_with("invariant 2:"), "{}", err.message);
}
