//! OMEN's own names as a shared vocabulary (NEXUS specification 15; authoring guidance section 6).
//!
//! OMEN publishes the names it defines itself as a `nexus::Vocabulary`: the inputs a domain accepts, the request
//! it makes for a disclosure, the types of event in its journal and its default visibility. The domain takes
//! those names from the same catalog, so the vocabulary and the engine cannot drift apart.

use nexus::{json, ErrorCode, SymbolKind, Value, Vocabulary};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::vocabulary::{InputType, JournalEventType, OWNER, VERSION};
use omen::{scenario, ContentPack, DomainConfig, OmenDomain};
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------- the names OMEN defines

#[test]
fn the_built_in_names_are_a_vocabulary_owned_by_omen_core() {
    let v = omen::builtin_vocabulary();
    assert_eq!((OWNER, VERSION), ("omen:core", env!("CARGO_PKG_VERSION")));
    for s in v.symbols() {
        assert_eq!((s.owner.as_str(), s.version.as_str()), (OWNER, VERSION), "{} {}", s.kind.as_str(), s.id);
    }
    assert_eq!(v.local(OWNER).count(), v.len());
    assert!(v.unresolved_in_definitions().is_empty(), "{:?}", v.unresolved_in_definitions());

    let of = |k: SymbolKind| -> Vec<&str> { v.of_kind(k).map(|s| s.id.as_str()).collect() };
    // The inputs the domain accepts, and the one request it makes under a name of its own.
    assert_eq!(
        of(SymbolKind::Action),
        [
            "core:acknowledge_disclosure",
            "core:disclose",
            "core:dispose_obligation",
            "core:record_request_ack",
            "core:record_task_result",
            "core:replace_binding",
            "core:resume_instance",
            "core:suspend_instance",
        ]
    );
    // The types of event in the narrative journal.
    assert_eq!(
        of(SymbolKind::Event),
        [
            "assertion.established",
            "assertion.reinterpreted",
            "diagnostic.cycle_detected",
            "disclosure.acknowledged",
            "graph.instantiated",
            "graph.resolved",
            "hold.result",
            "node.expired",
            "node.resolved",
            "node.selected",
            "obligation.disposed",
            "obligation.escalated",
            "obligation.opened",
            "outcome.ambiguous",
            "request.late_result",
            "role.hold_released",
            "role.hold_requested",
        ]
    );
    // The visibility a node has when it names none, and that every journal event of the domain's own has.
    assert_eq!(of(SymbolKind::ObserverPolicy), ["public"]);
    // OMEN defines no entity type, fact, relationship or resource: those belong to whoever fills the world slot.
    assert_eq!(v.len(), 8 + 17 + 1);

    // An action says what it takes; an event says what it carries.
    let field_names = |k: SymbolKind, id: &str, list: &str| -> Vec<String> {
        let s = v.get(k, id).unwrap_or_else(|| panic!("{id}"));
        s.definition.get(list).and_then(Value::as_list).unwrap().iter().map(|f| f.get("name").and_then(Value::as_str).unwrap().to_string()).collect()
    };
    assert_eq!(field_names(SymbolKind::Action, "core:record_task_result", "parameters"), ["request_id", "status", "result"]);
    assert_eq!(field_names(SymbolKind::Action, "core:replace_binding", "parameters"), ["instance_id", "role_id", "entity_id", "cause"]);
    assert_eq!(field_names(SymbolKind::Action, "core:disclose", "parameters"), ["audience_id", "content_ref", "data"]);
    assert_eq!(field_names(SymbolKind::Event, "role.hold_requested", "fields"), ["role", "entity", "hold"]);
    assert_eq!(field_names(SymbolKind::Event, "node.selected", "fields"), ["score"]);
}

#[test]
fn the_built_in_vocabulary_round_trips_as_a_symbol_file() {
    let v = omen::builtin_vocabulary();
    let file = v.to_file(OWNER, VERSION);
    let text = json::encode(&file);
    let mut again = Vocabulary::new();
    again.add_file(&json::parse(&text).unwrap()).unwrap();
    assert_eq!(again.hash(), v.hash());
    assert_eq!(again.len(), v.len());
    assert_eq!(json::encode(&again.to_file(OWNER, VERSION)), text);
    assert_eq!(again.imported(OWNER).count(), 0, "every built-in name is OMEN's own");
    // Built twice, it is the same file: nothing in it depends on when or where it was built.
    assert_eq!(json::encode(&omen::builtin_vocabulary().to_file(OWNER, VERSION)), text);
    // A plain JSON reader finds the names with no engine: this is all a script in a host needs to do.
    let entries = file.get("symbols").and_then(Value::as_list).unwrap();
    let has = |k: &str, id: &str| entries.iter().any(|s| s.get("kind").and_then(Value::as_str) == Some(k) && s.get("id").and_then(Value::as_str) == Some(id));
    assert!(has("action", "core:record_task_result") && has("event", "graph.resolved") && has("observer_policy", "public"));
}

#[test]
fn the_built_in_actions_are_the_inputs_the_domain_accepts() {
    let v = omen::builtin_vocabulary();
    let inputs: Vec<&str> = v.of_kind(SymbolKind::Action).filter(|s| s.definition.get("role").and_then(Value::as_str) == Some("input")).map(|s| s.id.as_str()).collect();
    let mut catalog: Vec<&str> = InputType::ALL.iter().map(|t| t.as_str()).collect();
    catalog.sort();
    assert_eq!(inputs, catalog);
    assert_eq!(inputs.len(), 7);

    let world = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), ContentPack::new("example:empty", "1"), &world.capabilities()).unwrap();
    // The domain knows every one of them: whatever it says about an empty payload, it is not "unknown input type".
    for (n, name) in inputs.iter().enumerate() {
        if let Err(e) = dom.submit_input(&format!("c:{n}"), name, None, Value::map([])) {
            assert!(!e.message.contains("unknown input type"), "{name}: {}", e.message);
        }
    }
    // And it knows no other.
    for other in ["core:disclose", "core:not_an_input", "record_task_result"] {
        let e = dom.submit_input(&format!("x:{other}"), other, None, Value::map([])).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidSchema);
        assert!(e.message.contains("unknown input type"), "{}", e.message);
    }
    assert_eq!(InputType::parse("core:record_task_result"), Some(InputType::RecordTaskResult));
    assert_eq!(InputType::parse("core:disclose"), None);
}

fn inquiry_world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("inquiry_world");
    for id in ["person:reviewer", "person:w1", "person:w2", "person:w3"] {
        w.add_entity(id, "individual", true);
    }
    for witness in ["person:w1", "person:w2", "person:w3"] {
        w.set_belief(witness, "example:report_location", true);
        w.set_relationship(witness, "person:reviewer", "example:trust", 80);
    }
    w.emit_event("example:review_requested", Value::map([]));
    w
}

fn done(d: &mut OmenDomain, input: &str, request: &str) {
    d.submit_input(&format!("{input}:{request}"), input, None, Value::map([("request_id", request.into()), ("status", "completed".into())])).unwrap();
}

/// Runs the reference scenario two ways and a graph with a held role, and returns the domains as they ended.
fn domains_after_running() -> Vec<(ContentPack, OmenDomain)> {
    let mut out = Vec::new();
    let reviewer = || BTreeMap::from([("reviewer_id".to_string(), Value::from("person:reviewer"))]);

    // Cooperation succeeds.
    let world = inquiry_world();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:1", "inquiry_world", 1), scenario::inquiry_pack(), &world.capabilities()).unwrap();
    dom.instantiate_graph("example:inquiry", reviewer(), "cmd:inst").unwrap();
    dom.process_epoch(&world, 10).unwrap();
    let request = dom.read_pending_requests(Some("world"))[0].request_id.clone();
    done(&mut dom, "core:record_task_result", &request);
    dom.process_epoch(&world, 10).unwrap();
    let request = dom.read_pending_requests(Some("disclosure"))[0].request_id.clone();
    done(&mut dom, "core:acknowledge_disclosure", &request);
    // A second answer to a request that has ended is recorded and changes nothing.
    done(&mut dom, "core:record_task_result", &request);
    dom.process_epoch(&world, 10).unwrap();
    assert_eq!(dom.instances.values().next().unwrap().terminal_outcome.as_deref(), Some("explained"));
    out.push((scenario::inquiry_pack(), dom));

    // No witness: the deadline resolves it.
    let mut world = inquiry_world();
    for w in ["person:w1", "person:w2", "person:w3"] {
        world.set_available(w, false);
    }
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:3", "inquiry_world", 1), scenario::inquiry_pack(), &world.capabilities()).unwrap();
    dom.instantiate_graph("example:inquiry", reviewer(), "cmd:inst").unwrap();
    dom.process_epoch(&world, 10).unwrap();
    world.advance_tick(20);
    dom.process_epoch(&world, 10).unwrap();
    assert_eq!(dom.instances.values().next().unwrap().terminal_outcome.as_deref(), Some("impossible"));
    out.push((scenario::inquiry_pack(), dom));

    // A role that holds whoever fills it, and an obligation an administrator disposes of.
    let pack = omen::load::content_pack(&json::parse(HEARING).unwrap()).unwrap();
    let mut world = ReferenceNarrativeWorld::new("w");
    world.add_entity("person:a", "individual", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 3), pack.clone(), &world.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:trial", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&world, 100).unwrap();
    for adapter in ["world", "host"] {
        let request = dom.read_pending_requests(Some(adapter))[0].request_id.clone();
        done(&mut dom, "core:record_task_result", &request);
    }
    dom.submit_input(
        "waive",
        "core:dispose_obligation",
        None,
        Value::map([("instance_id", inst.as_str().into()), ("obligation_def_id", "example:hear_the_witness".into()), ("disposition", "heard".into()), ("status", "fulfilled".into())]),
    )
    .unwrap();
    dom.process_epoch(&world, 100).unwrap();
    assert_eq!(dom.instances[&inst].status, omen::InstanceStatus::Resolved);
    out.push((pack, dom));
    out
}

const HEARING: &str = r#"{
  "pack_id": "example:trial_pack",
  "graphs": {"example:trial": {
    "version": 1,
    "completion_condition": {"op": "outcome_is", "node": "example:hearing", "outcome": "heard"},
    "roles": [{"id": "example:witness", "hold": {"refuses": ["*"], "reason": "must testify"}}],
    "nodes": [{"id": "example:hearing", "kind": "host_task", "roles": ["example:witness"],
               "start_effects": [{"type": "request_host_task", "task": "example:hold_hearing"}],
               "outcomes": [{"id": "heard", "order": 1, "when": {"op": "request_result_is", "value": "completed"}}]}],
    "obligations": [{"id": "example:hear_the_witness", "open_on": "example:hearing", "permitted_dispositions": ["heard"]}]
  }}
}"#;

#[test]
fn every_event_the_domain_records_is_a_built_in_event_with_the_fields_it_declares() {
    let v = omen::builtin_vocabulary();
    let mut seen = BTreeSet::new();
    for (_, dom) in domains_after_running() {
        for e in &dom.journal {
            let symbol = v.get(SymbolKind::Event, &e.event_type).unwrap_or_else(|| panic!("{} is not a built-in event", e.event_type));
            let declared: BTreeSet<&str> = symbol.definition.get("fields").and_then(Value::as_list).unwrap().iter().map(|f| f.get("name").and_then(Value::as_str).unwrap()).collect();
            let carried: BTreeSet<&str> = e.payload.as_map().unwrap().keys().map(String::as_str).collect();
            assert_eq!(carried, declared, "{}", e.event_type);
            seen.insert(e.event_type.clone());
        }
    }
    let seen: Vec<&str> = seen.iter().map(String::as_str).collect();
    assert_eq!(
        seen,
        [
            "assertion.established",
            "assertion.reinterpreted",
            "disclosure.acknowledged",
            "graph.instantiated",
            "graph.resolved",
            "hold.result",
            "node.resolved",
            "node.selected",
            "obligation.disposed",
            "obligation.escalated",
            "obligation.opened",
            "request.late_result",
            "role.hold_released",
            "role.hold_requested",
        ],
        "the runs above reach these; the rest of the catalog is the same enumeration"
    );
    let mut catalog: Vec<&str> = JournalEventType::ALL.iter().map(|t| t.as_str()).collect();
    catalog.sort();
    assert_eq!(catalog, v.of_kind(SymbolKind::Event).map(|s| s.id.as_str()).collect::<Vec<_>>());
}
