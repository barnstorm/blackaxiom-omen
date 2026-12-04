//! Starting a graph instance with its context is an input (spec 7.2, 22, 22.1: "Required input types include graph
//! instantiation"). Before: `instantiate_graph` was the only door, and nothing an envelope, an intent or the narrative
//! runner carried could reach it; link and the settlement composition always passed an empty context.

use nexus::{ErrorCode, Intent, NarrativeRunner, Provider, Receipt, Status, SymbolKind, Value};
use omen::vocabulary::InputType;
use omen::{scenario, ContentPack, DomainConfig, InstanceStatus, OmenDomain};
use std::collections::{BTreeMap, BTreeSet};

fn caps() -> BTreeSet<String> {
    [nexus::cap::STATE_QUERY, nexus::cap::HISTORY_READ, nexus::cap::ACTION_SUBMIT, nexus::cap::PRESENTATION_DISCLOSE].iter().map(|s| s.to_string()).collect()
}

const INSTANTIATE: &str = "core:instantiate_graph";

fn domain() -> OmenDomain {
    OmenDomain::create_domain(DomainConfig::new("d", "inquiry_world", 1), scenario::inquiry_pack(), &caps()).unwrap()
}

#[test]
fn a_graph_instance_is_started_through_the_input_envelope_with_its_context() {
    let mut dom = domain();
    let context = BTreeMap::from([("reviewer_id".to_string(), Value::from("person:reviewer"))]);
    let r: Receipt = dom
        .submit_input("cmd:inst", INSTANTIATE, None, Value::map([("graph_id", "example:inquiry".into()), ("context", Value::Map(context.clone()))]))
        .unwrap();
    assert_eq!(r.status, Status::Completed);
    assert_eq!(r.operation_id, "cmd:inst");
    let inst = r.message.clone();
    assert!(dom.instances.contains_key(&inst), "the receipt names the instance it started: {:?}", r.message);
    assert_eq!(dom.instances[&inst].graph_id, "example:inquiry");
    assert_eq!(dom.instances[&inst].context, context, "the context is the instance's, where its context roles read it");
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Running);

    // The context role reads it: with no world events yet, the reviewer is bound when the first node that names the
    // role is evaluated, and it is the one the context gave.
    let world = omen::provider::ReferenceNarrativeWorld::new("inquiry_world");
    let before = dom.revision;
    dom.process_epoch(&world, 10).unwrap();
    assert_eq!(dom.revision, before, "nothing was selected without the triggering event; the instance simply runs");
}

#[test]
fn the_same_input_reaches_the_domain_through_an_intent_and_through_the_narrative_runner() {
    // Through the provider contract, as any host's intent (NEXUS section 9).
    let mut dom = domain();
    let intent = Intent {
        operation_id: "op:1".into(),
        issuer_id: "host".into(),
        actor_ref: None,
        action_type: INSTANTIATE.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: Value::map([("graph_id", "example:inquiry".into()), ("context", Value::map([("reviewer_id", "person:reviewer".into())]))]),
    };
    let r = Provider::submit(&mut dom, &intent).unwrap();
    assert_eq!(r.status, Status::Completed);
    assert_eq!(dom.instances[&r.message].context.get("reviewer_id"), Some(&Value::from("person:reviewer")));
    // Through the narrative runner the composition drives.
    let r = NarrativeRunner::submit_narrative_input(&mut dom, "op:2", INSTANTIATE, Value::map([("graph_id", "example:inquiry".into())])).unwrap();
    assert_eq!(r.status, Status::Completed);
    assert_eq!(dom.instances.len(), 2, "no context is an empty context, not a refusal");
    assert!(dom.instances[&r.message].context.is_empty());
}

#[test]
fn one_command_id_is_one_payload_whichever_door_it_comes_through() {
    let mut dom = domain();
    let payload = Value::map([("graph_id", "example:inquiry".into()), ("context", Value::map([("reviewer_id", "person:reviewer".into())]))]);
    let by_input = dom.submit_input("cmd:1", INSTANTIATE, None, payload.clone()).unwrap().message;
    // The same command through the direct call is the same instance (AT-21), and a different payload under the same
    // id is refused (AT-22), whichever door either came through.
    assert_eq!(dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), "person:reviewer".into())]), "cmd:1").unwrap(), by_input);
    let e = dom.instantiate_graph("example:inquiry", BTreeMap::new(), "cmd:1").unwrap_err();
    assert_eq!(e.code, ErrorCode::DuplicateConflict);
    let e = dom.submit_input("cmd:1", INSTANTIATE, None, Value::map([("graph_id", "example:inquiry".into())])).unwrap_err();
    assert_eq!(e.code, ErrorCode::DuplicateConflict);
    // Replayed through the envelope with the same payload (graph and context), the direct call's command returns
    // its receipt: the one instance it made. A context left out is not an empty context written out.
    let direct = dom.instantiate_graph("example:inquiry", BTreeMap::new(), "cmd:2").unwrap();
    let replay = dom.submit_input("cmd:2", INSTANTIATE, None, Value::map([("graph_id", "example:inquiry".into()), ("context", Value::map([]))])).unwrap();
    assert_eq!(replay.message, direct);
    assert_eq!(dom.instances.len(), 2);
}

#[test]
fn an_input_that_cannot_start_an_instance_is_rejected_and_changes_nothing() {
    let mut dom = domain();
    let before = dom.revision;
    let e = dom.submit_input("cmd:x", INSTANTIATE, None, Value::map([])).unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidSchema, "no graph named: {}", e.message);
    let e = dom.submit_input("cmd:y", INSTANTIATE, None, Value::map([("graph_id", "example:none".into())])).unwrap_err();
    assert_eq!(e.code, ErrorCode::UnknownReference);
    let e = dom.submit_input("cmd:z", INSTANTIATE, None, Value::map([("graph_id", "example:inquiry".into()), ("context", "person:reviewer".into())])).unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidSchema, "a context is a map of values: {}", e.message);
    assert_eq!(dom.revision, before);
    assert!(dom.instances.is_empty());
    assert!(dom.journal.is_empty(), "a rejected input is not recorded as a graph instantiation");
    // And it is an input the domain knows, not an unknown type.
    let e = dom.submit_input("cmd:w", INSTANTIATE, None, Value::map([])).unwrap_err();
    assert!(!e.message.contains("unknown input type"), "{}", e.message);
}

#[test]
fn starting_an_instance_is_one_of_omen_s_published_inputs() {
    let t = InputType::parse(INSTANTIATE).expect("the input is in the catalog");
    assert_eq!(t.as_str(), INSTANTIATE);
    let v = omen::builtin_vocabulary();
    let s = v.get(SymbolKind::Action, INSTANTIATE).expect("the input is a built-in name");
    assert_eq!(s.definition.get("role").and_then(Value::as_str), Some("input"));
    let parameters: Vec<&str> = s.definition.get("parameters").and_then(Value::as_list).unwrap().iter().map(|f| f.get("name").and_then(Value::as_str).unwrap()).collect();
    assert_eq!(parameters, ["graph_id", "context"]);
    let pack: ContentPack = scenario::inquiry_pack();
    let _ = pack.manifest_hash();
}
