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
    let context = BTreeMap::from([("reviewer_id".into(), Value::from("person:reviewer"))]);
    let r: Receipt = dom
        .submit_input("cmd:inst", INSTANTIATE, None, Value::map([("graph_id", "example:inquiry".into()), ("context", Value::Map(context.clone().into()))]))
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

#[test]
fn om_r02_t2_provider_submit_validates_issuer_expected_revisions_and_execution_epoch() {
    let mut cfg = DomainConfig::new("d", "inquiry_world", 1);
    cfg.authorized_issuers.insert("host:controller".into());
    cfg.execution_epoch = Some(7);
    let mut dom = OmenDomain::create_domain(cfg, scenario::inquiry_pack(), &caps()).unwrap();
    let domain_id = dom.describe().instance_id;

    let make_intent = |op: &str, issuer: &str, exp_rev: Option<&str>, epoch: Option<u64>| Intent {
        operation_id: op.into(),
        issuer_id: issuer.into(),
        actor_ref: None,
        action_type: INSTANTIATE.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: exp_rev
            .map(|r| BTreeMap::from([(domain_id.clone(), r.to_string())]))
            .unwrap_or_default(),
        execution_epoch: epoch,
        parameters: Value::map([("graph_id", "example:inquiry".into())]),
    };

    let before_rev = dom.revision;
    // Empty issuer is always refused.
    let err = Provider::submit(&mut dom, &make_intent("op:empty", "", None, Some(7))).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotAuthorised);
    // Unauthorized issuer is refused.
    let err = Provider::submit(&mut dom, &make_intent("op:rogue", "rogue:actor", None, Some(7))).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotAuthorised);
    // Unauthenticated submit_input is refused when authorized_issuers is configured.
    let err = dom.submit_input("op:no_issuer", INSTANTIATE, None, Value::map([("graph_id", "example:inquiry".into())])).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotAuthorised);
    // Stale or missing execution_epoch is refused.
    let err = Provider::submit(&mut dom, &make_intent("op:no_epoch", "host:controller", None, None)).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotAuthorised);
    let err = Provider::submit(&mut dom, &make_intent("op:stale_epoch", "host:controller", None, Some(6))).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotAuthorised);
    // Stale expected_revisions is refused with RevisionConflict.
    let err = Provider::submit(&mut dom, &make_intent("op:stale_rev", "host:controller", Some("r999"), Some(7))).unwrap_err();
    assert_eq!(err.code, ErrorCode::RevisionConflict);
    // Nothing mutated on any refusal.
    assert_eq!(dom.revision, before_rev);
    assert!(dom.instances.is_empty());

    // Valid issuer, matching expected_revisions, and matching execution_epoch succeed.
    let cur_rev = format!("r{}", dom.revision);
    let ok = Provider::submit(&mut dom, &make_intent("op:ok", "host:controller", Some(&cur_rev), Some(7))).unwrap();
    assert_eq!(ok.status, Status::Completed);
    assert_eq!(dom.instances.len(), 1);

    // Replaying the same operation_id with the same payload by an authorized issuer is idempotent (no second instance),
    // while an unauthorized issuer cannot replay it, and a different payload is DuplicateConflict.
    let replay = Provider::submit(&mut dom, &make_intent("op:ok", "host:controller", Some(&cur_rev), Some(7))).unwrap();
    assert_eq!(replay.message, ok.message);
    assert_eq!(dom.instances.len(), 1);
    let rogue_replay = Provider::submit(&mut dom, &make_intent("op:ok", "rogue:actor", Some(&cur_rev), Some(7))).unwrap_err();
    assert_eq!(rogue_replay.code, ErrorCode::NotAuthorised);
    let mut conflict = make_intent("op:ok", "host:controller", None, Some(7));
    conflict.parameters = Value::map([("graph_id", "example:inquiry".into()), ("context", Value::map([("k", "v".into())]))]);
    assert_eq!(Provider::submit(&mut dom, &conflict).unwrap_err().code, ErrorCode::DuplicateConflict);

    // Direct submit_input_as enforces authorized_issuers and expected_revision too.
    let err = dom.submit_input_as("op:as_bad", INSTANTIATE, "rogue:actor", None, Value::map([("graph_id", "example:inquiry".into())])).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotAuthorised);
    let err = dom.submit_input_as("op:as_stale", INSTANTIATE, "host:controller", Some(0), Value::map([("graph_id", "example:inquiry".into())])).unwrap_err();
    assert_eq!(err.code, ErrorCode::RevisionConflict);
    let cur = dom.revision;
    let ok2 = dom.submit_input_as("op:as_ok", INSTANTIATE, "host:controller", Some(cur), Value::map([("graph_id", "example:inquiry".into())])).unwrap();
    assert_eq!(ok2.status, Status::Completed);
    assert_eq!(dom.instances.len(), 2);
}

#[test]
fn an_administrative_input_writes_its_audit_record() {
    // Spec 24.3, 22.1 (tw 520): core:suspend_instance, core:resume_instance, and core:replace_binding
    // each emit an audit journal record carrying instance, actor/issuer and cause, surviving save/restore.
    let mut cfg = DomainConfig::new("d", "inquiry_world", 1);
    cfg.authorized_issuers.insert("host:admin".into());
    let mut dom = OmenDomain::create_domain(cfg, scenario::inquiry_pack(), &caps()).unwrap();
    let mut w = omen::provider::ReferenceNarrativeWorld::new("inquiry_world");
    w.add_entity("person:reviewer", "individual", true);
    w.add_entity("person:w1", "individual", true);
    w.add_entity("person:w2", "individual", true);
    w.set_belief("person:w1", "example:report_location", true);
    w.set_belief("person:w2", "example:report_location", true);
    w.set_relationship("person:w1", "person:reviewer", "example:trust", 80);
    w.set_relationship("person:w2", "person:reviewer", "example:trust", 80);
    w.emit_event("example:review_requested", Value::map([]));
    let inst = dom
        .submit_input_as(
            "cmd:inst",
            INSTANTIATE,
            "host:admin",
            None,
            Value::map([("graph_id", "example:inquiry".into()), ("context", Value::map([("reviewer_id", "person:reviewer".into())]))]),
        )
        .unwrap()
        .message;
    // Run one epoch so open_inquiry and identify_witness bind example:witness to person:w1.
    dom.process_epoch(&w, 2).unwrap();

    // 1. Suspend instance -> graph.suspended audit record.
    dom.submit_input_as("cmd:susp", "core:suspend_instance", "host:admin", None, Value::map([("instance_id", inst.as_str().into())])).unwrap();
    let susp_ev = dom
        .journal
        .iter()
        .find(|e| e.event_type == "graph.suspended" && e.instance_id == inst)
        .expect("core:suspend_instance must write graph.suspended audit record");
    assert_eq!(susp_ev.payload.get("graph_id").and_then(Value::as_str), Some("example:inquiry"));
    assert_eq!(susp_ev.payload.get("issuer_id").and_then(Value::as_str), Some("host:admin"));

    // 2. Resume instance -> graph.resumed audit record.
    dom.submit_input_as("cmd:res", "core:resume_instance", "host:admin", None, Value::map([("instance_id", inst.as_str().into())])).unwrap();
    let res_ev = dom
        .journal
        .iter()
        .find(|e| e.event_type == "graph.resumed" && e.instance_id == inst)
        .expect("core:resume_instance must write graph.resumed audit record");
    assert_eq!(res_ev.payload.get("graph_id").and_then(Value::as_str), Some("example:inquiry"));
    assert_eq!(res_ev.payload.get("issuer_id").and_then(Value::as_str), Some("host:admin"));

    // 3. Replace binding -> binding.replaced audit record.
    dom.submit_input_as(
        "cmd:rep",
        "core:replace_binding",
        "host:admin",
        None,
        Value::map([
            ("instance_id", inst.as_str().into()),
            ("role_id", "example:witness".into()),
            ("entity_id", "person:w2".into()),
            ("cause", "recused".into()),
        ]),
    )
    .unwrap();
    let rep_ev = dom
        .journal
        .iter()
        .find(|e| e.event_type == "binding.replaced" && e.instance_id == inst)
        .expect("core:replace_binding must write binding.replaced audit record");
    assert_eq!(rep_ev.payload.get("role_id").and_then(Value::as_str), Some("example:witness"));
    assert_eq!(rep_ev.payload.get("cause").and_then(Value::as_str), Some("recused"));
    assert_eq!(rep_ev.payload.get("issuer_id").and_then(Value::as_str), Some("host:admin"));
    assert_eq!(rep_ev.payload.get("old_entities"), Some(&Value::List(vec!["person:w1".into()])));
    assert_eq!(rep_ev.payload.get("new_entities"), Some(&Value::List(vec!["person:w2".into()])));

    // Audit records survive checkpoint and restore and pass all invariants.
    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(dom.cfg.clone(), scenario::inquiry_pack(), &caps()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    restored.check_invariants().unwrap();
    assert!(restored.journal.iter().any(|e| e.event_type == "graph.suspended" && e.instance_id == inst));
    assert!(restored.journal.iter().any(|e| e.event_type == "graph.resumed" && e.instance_id == inst));
    assert!(restored.journal.iter().any(|e| e.event_type == "binding.replaced" && e.instance_id == inst));
}

#[test]
fn a_cancel_input_cancels_the_instance_and_its_occurrences_and_requests() {
    // Spec 7.2, 22.1 (tw 543): core:cancel_instance transitions the instance to Cancelled, cancels open
    // occurrences, marks their requests CancelRequested (removed from NarrativeRunner::pending_requests),
    // releases reservations, records graph.cancelled and node.cancelled, and forbids new selections.
    let mut w = omen::provider::ReferenceNarrativeWorld::new("inquiry_world");
    w.add_entity("person:reviewer", "individual", true);
    w.add_entity("person:w1", "individual", true);
    w.set_belief("person:w1", "example:report_location", true);
    w.set_relationship("person:w1", "person:reviewer", "example:trust", 80);
    w.emit_event("example:review_requested", Value::map([]));
    let mut dom = domain();
    let inst = dom
        .instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), "person:reviewer".into())]), "cmd:inst")
        .unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(NarrativeRunner::pending_requests(&dom).len(), 1, "reveal_report has one pending world request");
    let req_id = dom.read_pending_requests(Some("world"))[0].request_id.clone();

    let r = dom
        .submit_input("cmd:cancel", "core:cancel_instance", None, Value::map([("instance_id", inst.as_str().into()), ("reason", "aborted".into())]))
        .unwrap();
    assert_eq!(r.status, Status::Completed);
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Cancelled);
    assert!(dom.instances[&inst].occurrences.values().all(|o| o.status.is_terminal()));
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.status == omen::OccurrenceStatus::Cancelled));
    assert_eq!(dom.outbox[&req_id].status, omen::RequestStatus::CancelRequested);
    assert!(NarrativeRunner::pending_requests(&dom).is_empty(), "cancel_requested requests are not listed for dispatch");
    assert!(dom.reservations.is_empty());
    assert!(dom.journal.iter().any(|e| e.event_type == "graph.cancelled" && e.instance_id == inst));
    assert!(dom.journal.iter().any(|e| e.event_type == "node.cancelled" && e.instance_id == inst));
    // Re-cancelling or suspending a cancelled instance is refused.
    assert_eq!(
        dom.submit_input("cmd:cancel2", "core:cancel_instance", None, Value::map([("instance_id", inst.as_str().into())])).unwrap_err().code,
        ErrorCode::InvalidTransition
    );
    assert_eq!(
        dom.submit_input("cmd:susp", "core:suspend_instance", None, Value::map([("instance_id", inst.as_str().into())])).unwrap_err().code,
        ErrorCode::InvalidTransition
    );
    dom.check_invariants().unwrap();
}

#[test]
fn an_external_event_reaches_the_epoch_through_the_gateway_in_gateway_sequence() {
    // Spec 22.1, 19.2 (tw 503): core:ingest_external_event is a published input type, validates issuer/schema/world/idempotency,
    // queues the event with a durable gateway sequence, survives checkpoint/restore, and delivers it in the next epoch
    // in gateway sequence order.
    let t = InputType::parse("core:ingest_external_event").expect("core:ingest_external_event must be in InputType");
    assert_eq!(t.as_str(), "core:ingest_external_event");
    let v = omen::builtin_vocabulary();
    assert!(v.get(SymbolKind::Action, "core:ingest_external_event").is_some(), "published in builtin_vocabulary");

    let pack = omen::load::content_pack(&nexus::json::parse(r#"{
        "pack_id": "t:ext_events",
        "graphs": {
            "t:g": {
                "nodes": [
                    {"id": "t:first", "kind": "observe",
                     "eligibility": {"op": "event_occurred", "event_type": "t:signal_a"},
                     "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"},
                                   "effects": [{"type": "set_gate", "gate": "t:got_a"}]}]},
                    {"id": "t:second", "kind": "observe",
                     "eligibility": {"op": "all", "args": [
                         {"op": "gate_active", "gate_id": "t:got_a"},
                         {"op": "event_matched", "event_type": "t:signal_b", "payload_equals": {"code": "ok"}}
                     ]},
                     "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}
                ],
                "completion_condition": {"op": "outcome_is", "node": "t:second", "outcome": "done"}
            }
        }
    }"#).unwrap()).unwrap();
    let world = omen::provider::ReferenceNarrativeWorld::new("w:ext");
    let mut cfg = DomainConfig::new("d:ext", "w:ext", 1);
    cfg.authorized_issuers.insert("host:gateway".into());
    let mut dom = OmenDomain::create_domain(cfg.clone(), pack.clone(), &world.capabilities).unwrap();
    let inst = dom.submit_input_as("cmd:start", INSTANTIATE, "host:gateway", None, Value::map([("graph_id", "t:g".into())])).unwrap().message;

    // Unknown world_id is refused IncompatibleVersion without mutation.
    let err = dom.submit_input_as(
        "cmd:bad_world",
        "core:ingest_external_event",
        "host:gateway",
        None,
        Value::map([("event_type", "t:signal_a".into()), ("world_id", "w:other".into())]),
    ).unwrap_err();
    assert_eq!(err.code, ErrorCode::IncompatibleVersion);

    // Missing event_type is refused InvalidSchema.
    let err = dom.submit_input_as("cmd:no_type", "core:ingest_external_event", "host:gateway", None, Value::map([])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidSchema);

    // Submit two external events in order: signal_a (seq 1) then signal_b (seq 2).
    let r1 = dom.submit_input_as(
        "cmd:ev1",
        "core:ingest_external_event",
        "host:gateway",
        None,
        Value::map([("event_type", "t:signal_a".into()), ("world_id", "w:ext".into())]),
    ).unwrap();
    assert_eq!(r1.status, Status::Queued, "ingested external event returns Queued until merged in epoch");
    let seq1 = r1.details.get("gateway_sequence").and_then(Value::as_int).expect("gateway_sequence in receipt");

    let r2 = dom.submit_input_as(
        "cmd:ev2",
        "core:ingest_external_event",
        "host:gateway",
        None,
        Value::map([
            ("event_type", "t:signal_b".into()),
            ("world_id", "w:ext".into()),
            ("payload", Value::map([("code", "ok".into())])),
        ]),
    ).unwrap();
    assert_eq!(r2.status, Status::Queued);
    let seq2 = r2.details.get("gateway_sequence").and_then(Value::as_int).expect("gateway_sequence in receipt");
    assert!(seq2 > seq1, "strictly increasing gateway sequences: {seq1} < {seq2}");

    // Duplicate same payload is idempotent; conflicting payload is DuplicateConflict.
    assert_eq!(
        dom.submit_input_as("cmd:ev1", "core:ingest_external_event", "host:gateway", None, Value::map([("event_type", "t:signal_a".into()), ("world_id", "w:ext".into())])).unwrap().details,
        r1.details
    );
    assert_eq!(
        dom.submit_input_as("cmd:ev1", "core:ingest_external_event", "host:gateway", None, Value::map([("event_type", "t:other".into())])).unwrap_err().code,
        ErrorCode::DuplicateConflict
    );

    // Queued external events survive checkpoint & restore before the epoch runs.
    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.pending_gateway_input_count(), 2);

    let er = restored.process_epoch(&world, 16).unwrap();
    assert_eq!(er.merged_gateway_sequences, vec![seq1 as u64, seq2 as u64]);
    assert_eq!(restored.instances[&inst].status, InstanceStatus::Resolved);
    assert_eq!(restored.pending_gateway_input_count(), 0);
    restored.check_invariants().unwrap();
}

#[test]
fn an_input_from_an_issuer_without_authority_is_refused_and_changes_nothing() {
    // Spec 22.1, 22.2 (tw 503): unauthorized issuers are refused across all input types with zero state mutation.
    let mut cfg = DomainConfig::new("d", "inquiry_world", 1);
    cfg.authorized_issuers.insert("host:trusted".into());
    let mut dom = OmenDomain::create_domain(cfg, scenario::inquiry_pack(), &caps()).unwrap();
    let inst = dom.submit_input_as("cmd:inst", INSTANTIATE, "host:trusted", None, Value::map([("graph_id", "example:inquiry".into())])).unwrap().message;
    let before_hash = dom.state_hash();
    let before_journal = dom.journal.len();

    for (cid, ty, payload) in [
        ("c:1", "core:suspend_instance", Value::map([("instance_id", inst.as_str().into())])),
        ("c:2", "core:cancel_instance", Value::map([("instance_id", inst.as_str().into())])),
        ("c:3", "core:ingest_external_event", Value::map([("event_type", "example:review_requested".into())])),
    ] {
        let err = dom.submit_input_as(cid, ty, "untrusted:caller", None, payload).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotAuthorised, "{ty}");
    }
    assert_eq!(dom.state_hash(), before_hash);
    assert_eq!(dom.journal.len(), before_journal);
}
