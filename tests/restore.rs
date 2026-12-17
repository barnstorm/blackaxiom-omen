//! Restore from a checkpoint (OMEN 27; NEXUS §18 `checkpoint.restore`): `OmenDomain` speaks `nexus::Checkpoint`
//! over the form `export_checkpoint` writes, locked to the content it was made from. AT-39, AT-40, AT-47.

use nexus::{cap, Checkpoint, ErrorCode, Observer, Provider, Value};
use omen::decision::{DecisionAnswer, DecisionRequest};
use omen::domain::{DomainConfig, OmenDomain};
use omen::provider::ReferenceNarrativeWorld;
use omen::schema::RoleHold;
use omen::scenario;
use omen::state::InstanceStatus;
use omen::WorldView;
use std::collections::BTreeMap;

/// The reference scenario's world: a reviewer, three witnesses who know where the report is and trust the
/// reviewer, and the request that opens the inquiry.
fn world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("inquiry_world");
    w.add_entity("person:reviewer", "individual", true);
    for witness in ["person:w1", "person:w2", "person:w3"] {
        w.add_entity(witness, "individual", true);
        w.set_belief(witness, "example:report_location", true);
        w.set_relationship(witness, "person:reviewer", "example:trust", 80);
    }
    w.emit_event("example:review_requested", Value::map([]));
    w
}

fn domain(id: &str, pack: omen::ContentPack) -> OmenDomain {
    OmenDomain::create_domain(DomainConfig::new(id, "inquiry_world", 1), pack, &world().capabilities()).unwrap()
}

fn start(dom: &mut OmenDomain) -> String {
    dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), "person:reviewer".into())]), "cmd:inst").unwrap()
}

/// The checkpoint with `key` of its body replaced by `v`, checksummed again when `rechecksum` (else the old
/// checksum stays and the tampering shows).
fn rebody(cp: &Value, key: &str, v: Value, rechecksum: bool) -> Value {
    let Value::Map(mut body) = cp.get("body").cloned().expect("a body") else { panic!("body must be a map") };
    body.insert(key.into(), v);
    let checksum = if rechecksum { nexus::json::hash(&Value::Map(body.clone())) } else { cp.get("checksum").and_then(Value::as_str).unwrap().to_string() };
    Value::map([("body", Value::Map(body)), ("checksum", checksum.as_str().into())])
}

/// AT-39, and the restore the audit named: a domain restored from another's checkpoint, after an epoch, is that
/// domain (its state hash, pending work, bindings, receipts and history), and its next epoch is the original's,
/// to the same state hash, through to the end of the inquiry.
#[test]
fn a_restored_domain_is_the_saved_one_and_its_next_epoch_is_the_originals() {
    let w = world();
    let mut a = domain("dom", scenario::inquiry_pack());
    let inst = start(&mut a);
    a.process_epoch(&w, 10).unwrap();
    assert_eq!(a.read_pending_requests(Some("world")).len(), 1, "the inquiry asked the witness to share the report");
    let cp = a.export_checkpoint();
    let saved = a.state_hash();
    let head = Provider::get_frontier(&a, "omen").unwrap().cursor;
    assert!(head > 1, "the journal has events: {head}");

    let mut b = domain("dom", scenario::inquiry_pack());
    b.set_decision_point(|_: &DecisionRequest| DecisionAnswer::Choose(0));
    let as_checkpoint: &mut dyn Checkpoint = &mut b;
    Checkpoint::restore_checkpoint(as_checkpoint, &cp).unwrap();
    assert_eq!(Checkpoint::state_hash(as_checkpoint), saved, "AT-39: the restored state hash is the original's");
    // The same state, not only the same hash: the bindings, the pending request, the receipts, the frontier and the
    // journal are the saved one's, and history reads continue from the saved head.
    assert_eq!(b.instances[&inst].bindings["example:witness"].entities, vec!["person:w1".to_string()]);
    assert_eq!(b.read_pending_requests(None), a.read_pending_requests(None));
    assert_eq!(Provider::status(&b, "cmd:inst").unwrap(), Provider::status(&a, "cmd:inst").unwrap());
    let again = Value::map([("graph_id", "example:inquiry".into()), ("context", Value::Map(BTreeMap::from([("reviewer_id".into(), "person:reviewer".into())]).into()))]);
    assert_eq!(b.submit_input("cmd:inst", "core:instantiate_graph", None, again).unwrap().message, inst, "the saved receipt answers the same command again");
    assert_eq!(Provider::get_frontier(&b, "omen").unwrap(), Provider::get_frontier(&a, "omen").unwrap());
    let host = Observer::unrestricted("host");
    assert_eq!(b.read_history(0, 1000, &host).unwrap(), a.read_history(0, 1000, &host).unwrap());
    assert_eq!(
        Provider::read_events(&b, nexus::journal::NARRATIVE, head - 2, None, &nexus::EventFilter::any(), &host, 10).unwrap(),
        Provider::read_events(&a, nexus::journal::NARRATIVE, head - 2, None, &nexus::EventFilter::any(), &host, 10).unwrap()
    );
    assert_eq!(Provider::read_events(&b, nexus::journal::NARRATIVE, head, None, &nexus::EventFilter::any(), &host, 10).unwrap().events.len(), 0, "reading from the saved head is an empty page, not a panic");
    assert!(b.has_decision_point(), "the receiver's decision point is its own: a host sets it again after a load");

    // The next epoch: the same inputs and the same world, and the restored domain does what the original does, to
    // the same state hash (the ids it allocates next are the original's next ids).
    let req = a.read_pending_requests(Some("world"))[0].request_id.clone();
    for dom in [&mut a, &mut b] {
        dom.submit_input("cmd:reveal_done", "core:record_task_result", None, Value::map([("request_id", req.as_str().into()), ("status", "completed".into())])).unwrap();
    }
    let ea = a.process_epoch(&w, 10).unwrap();
    let eb = b.process_epoch(&w, 10).unwrap();
    assert_eq!((eb.occurrences_selected, eb.requests_created, eb.events_processed, eb.revision), (ea.occurrences_selected, ea.requests_created, ea.events_processed, ea.revision));
    assert_eq!(b.state_hash(), a.state_hash(), "the restored domain's next epoch reaches the original's state hash");
    assert_eq!(b.read_pending_requests(Some("disclosure")).len(), 1);

    // And the one after, through the disclosure, to the end of the inquiry.
    let disc = a.read_pending_requests(Some("disclosure"))[0].request_id.clone();
    for dom in [&mut a, &mut b] {
        dom.submit_input("cmd:disc_ack", "core:acknowledge_disclosure", None, Value::map([("request_id", disc.as_str().into())])).unwrap();
    }
    a.process_epoch(&w, 10).unwrap();
    b.process_epoch(&w, 10).unwrap();
    assert_eq!(b.state_hash(), a.state_hash());
    assert_eq!(b.instances[&inst].status, InstanceStatus::Resolved);
    assert_eq!(b.instances[&inst].terminal_outcome.as_deref(), Some("explained"));
    b.check_invariants().unwrap();
    assert!(Provider::describe(&b).has(cap::CHECKPOINT_RESTORE), "and the descriptor says so");
}

/// AT-40: a checkpoint from another pack, another domain or another world is refused and the receiver is as it
/// was; so is a tampered one, under its checksum or around a state that is not its hash's.
#[test]
fn a_checkpoint_from_another_pack_or_a_tampered_one_is_refused_and_nothing_changes() {
    let mut a = domain("dom", scenario::inquiry_pack());
    start(&mut a);
    let cp = a.export_checkpoint();
    let saved = a.state_hash();

    // Another pack: the same graphs under another version, so another content hash.
    let mut other_pack = scenario::inquiry_pack();
    other_pack.version = "1.0.1".into();
    assert_ne!(other_pack.manifest_hash(), scenario::inquiry_pack().manifest_hash());
    let mut c = domain("dom", other_pack);
    let before = c.state_hash();
    let refused = c.restore_checkpoint(&cp).unwrap_err();
    assert_eq!(refused.code, ErrorCode::IncompatibleVersion, "{refused}");
    assert!(refused.message.contains("content"), "the reason names the content: {refused}");
    assert!(c.instances.is_empty(), "a refused restore changes nothing");
    assert_eq!(c.state_hash(), before);

    // Another domain, another world.
    let mut d = domain("elsewhere", scenario::inquiry_pack());
    assert_eq!(d.restore_checkpoint(&cp).unwrap_err().code, ErrorCode::IncompatibleVersion);
    assert!(d.instances.is_empty());
    let mut e = OmenDomain::create_domain(DomainConfig::new("dom", "other_world", 1), scenario::inquiry_pack(), &world().capabilities()).unwrap();
    assert_eq!(e.restore_checkpoint(&cp).unwrap_err().code, ErrorCode::IncompatibleVersion);

    // Tampered: a field changed under the checksum.
    let under = rebody(&cp, "world_id", "elsewhere".into(), false);
    assert_eq!(a.restore_checkpoint(&under).unwrap_err().code, ErrorCode::InvalidSchema);
    // Tampered: the state changed and the checksum follows, so the state is no longer the one hashed.
    let Value::Map(mut state) = cp.get("body").unwrap().get("state").cloned().unwrap() else { panic!("state must be a map") };
    state.insert("revision".into(), 999i64.into());
    let around = rebody(&cp, "state", Value::Map(state), true);
    assert_eq!(a.restore_checkpoint(&around).unwrap_err().code, ErrorCode::InvalidSchema);
    // Not a checkpoint at all.
    assert_eq!(a.restore_checkpoint(&Value::Null).unwrap_err().code, ErrorCode::InvalidSchema);
    assert_eq!(a.state_hash(), saved, "the source domain is as it was");
}

/// AT-47: the provider events committed after the save are the restored domain's next inputs, once: its cursor is
/// the saved one, an epoch takes it to where the original's is, and a world behind the saved cursor is refused.
#[test]
fn unread_world_events_after_a_save_are_processed_once_by_the_restored_domain() {
    let mut w = world();
    let mut a = domain("dom", scenario::inquiry_pack());
    start(&mut a);
    a.process_epoch(&w, 10).unwrap();
    let cp = a.export_checkpoint();
    assert_eq!(a.world_cursor, 1);
    // Two events the narrative has not read when the save is made.
    w.emit_event("example:later", Value::map([]));
    w.emit_event("example:later", Value::map([]));
    assert!(a.validate_checkpoint_compatibility(&cp, &w).is_ok());
    let empty = ReferenceNarrativeWorld::new("inquiry_world");
    assert_eq!(empty.cursor(), 0, "a world with nothing committed");
    assert_eq!(a.validate_checkpoint_compatibility(&cp, &empty).unwrap_err().code, ErrorCode::HistoryGap);

    let mut b = domain("dom", scenario::inquiry_pack());
    b.restore_checkpoint(&cp).unwrap();
    assert_eq!(b.world_cursor, 1, "the saved cursor, not the world's head");
    let eb = b.process_epoch(&w, 10).unwrap();
    assert_eq!(eb.events_processed, 2);
    let ea = a.process_epoch(&w, 10).unwrap();
    assert_eq!((ea.events_processed, a.world_cursor), (2, 3));
    assert_eq!(b.world_cursor, 3);
    assert_eq!(b.state_hash(), a.state_hash());
    assert_eq!(b.process_epoch(&w, 10).unwrap().events_processed, 0, "once");
}

/// Every record round-trips: a checkpoint taken after a hold was asked for and a binding replaced (the
/// cooperation path, through its disclosure), and after escalations, a gate, an urgency adjustment and a broken
/// obligation ended the inquiry (the deadline path), restores to the same state and the same pending work.
#[test]
fn holds_replacements_escalations_and_disclosures_survive_a_restore() {
    let mut pack = scenario::inquiry_pack();
    pack.graphs.get_mut("example:inquiry").unwrap().roles.get_mut("example:witness").unwrap().hold =
        Some(RoleHold { refuses: vec!["core:deactivate_individual".into()], reason: "must testify".into() });
    let play = |path: &str| {
        let mut w = world();
        if path == "deadline" {
            for witness in ["person:w1", "person:w2", "person:w3"] {
                w.set_available(witness, false);
            }
        }
        let mut d = OmenDomain::create_domain(DomainConfig::new("dom", "inquiry_world", 1), pack.clone(), &w.capabilities()).unwrap();
        let inst = start(&mut d);
        d.process_epoch(&w, 10).unwrap();
        if path == "cooperation" {
            // The witness is held for the role, and the role is then given to another: the history is kept.
            assert_eq!(d.holds.len(), 1);
            d.submit_input("cmd:replace", "core:replace_binding", None, Value::map([("instance_id", inst.as_str().into()), ("role_id", "example:witness".into()), ("entity_id", "person:w3".into()), ("cause", "person:w1 withdrew".into())])).unwrap();
            let share = d.read_pending_requests(Some("world")).into_iter().find(|r| r.action_type == "example:share_report").unwrap().request_id;
            d.submit_input("cmd:reveal_done", "core:record_task_result", None, Value::map([("request_id", share.into()), ("status", "completed".into())])).unwrap();
            d.process_epoch(&w, 10).unwrap();
            let disc = d.read_pending_requests(Some("disclosure"))[0].request_id.clone();
            d.submit_input("cmd:disc_ack", "core:acknowledge_disclosure", None, Value::map([("request_id", disc.into())])).unwrap();
        } else {
            w.advance_tick(20);
        }
        d.process_epoch(&w, 10).unwrap();
        assert_eq!(d.instances[&inst].status, InstanceStatus::Resolved, "{path}");
        d.check_invariants().unwrap();
        d
    };
    for path in ["cooperation", "deadline"] {
        let d = play(path);
        let cp = d.export_checkpoint();
        let mut r = domain("dom", pack.clone());
        r.restore_checkpoint(&cp).unwrap();
        assert_eq!(r.canonical_state(), d.canonical_state(), "{path}: every record as it was");
        assert_eq!(r.holds, d.holds, "{path}: the holds");
        assert_eq!(r.read_pending_requests(None), d.read_pending_requests(None), "{path}: the pending work");
        assert_eq!(r.read_history(0, 1000, &Observer::unrestricted("host")).unwrap().len(), d.journal.len(), "{path}: the journal");
        r.check_invariants().unwrap();
    }
}

#[test]
fn om_r02_t4_dispatched_cancelled_cancel_requested_invalidated_failed_and_reconciliation_survive_restore() {
    use omen::{load, OccurrenceStatus, RequestStatus};

    const PACK: &str = r#"{"pack_id": "t:t4", "graphs": {"t:g": {
        "nodes": [
            {"id": "t:disp", "kind": "world_action", "exclusion_keys": ["t:k_disp"],
             "start_effects": [{"type": "request_world_action", "action": "t:act_disp"}],
             "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]},
            {"id": "t:cancel_me", "kind": "world_action", "exclusion_keys": ["t:k_cancel"],
             "start_effects": [{"type": "request_world_action", "action": "t:act_cancel"}],
             "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]},
            {"id": "t:inv_me", "kind": "world_action", "exclusion_keys": ["t:k_inv"],
             "invalidation": {"when": {"op": "fact_equals", "key": "t:abort", "value": true}, "states": ["active"]},
             "start_effects": [{"type": "request_world_action", "action": "t:act_inv"}],
             "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]},
            {"id": "t:fail_me", "kind": "world_action", "exclusion_keys": ["t:k_fail"],
             "failure_policy": {"kind": "retry", "max_attempts": 2},
             "start_effects": [{"type": "request_world_action", "action": "t:act_fail"}],
             "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]}
        ],
        "completion_condition": {"op": "lit", "value": "false"}
    }}}"#;

    let pack = load::content_pack(&nexus::json::parse(PACK).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom", "w", 1), pack.clone(), &w.capabilities()).unwrap();
    let inst1 = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:i1").unwrap();
    let inst2 = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:i2").unwrap();
    dom.process_epoch(&w, 10).unwrap();

    let occ_req = |d: &OmenDomain, iid: &str, nid: &str| -> (String, String) {
        let o = d.instances[iid].occurrences.values().find(|o| o.node_id == nid).unwrap();
        (o.occurrence_id.clone(), o.request_ids.last().unwrap().clone())
    };

    // 1. Mark t:disp request as Dispatched.
    let (_, req_disp) = occ_req(&dom, &inst1, "t:disp");
    dom.submit_input("cmd:disp", "core:record_request_dispatched", None, Value::map([("request_id", req_disp.as_str().into())])).unwrap();
    assert_eq!(dom.outbox[&req_disp].status, RequestStatus::Dispatched);

    // 2. Cancel t:cancel_me occurrence explicitly -> OccurrenceStatus::Cancelled + RequestStatus::CancelRequested.
    let (occ_cancel, req_cancel) = occ_req(&dom, &inst1, "t:cancel_me");
    dom.submit_input(
        "cmd:cancel_occ",
        "core:cancel_occurrence",
        None,
        Value::map([("instance_id", inst1.as_str().into()), ("occurrence_id", occ_cancel.as_str().into()), ("reason", "player_aborted".into())]),
    )
    .unwrap();
    assert_eq!(dom.instances[&inst1].occurrences[&occ_cancel].status, OccurrenceStatus::Cancelled);
    assert_eq!(dom.outbox[&req_cancel].status, RequestStatus::CancelRequested);
    assert!(!dom.reservations.contains_key("t:k_cancel"));

    // 3. Invalidate t:inv_me via invalidation rule -> OccurrenceStatus::Invalidated + RequestStatus::CancelRequested.
    w.set_fact("t:abort", Value::Bool(true));
    dom.process_epoch(&w, 10).unwrap();
    let (occ_inv, req_inv) = occ_req(&dom, &inst1, "t:inv_me");
    assert_eq!(dom.instances[&inst1].occurrences[&occ_inv].status, OccurrenceStatus::Invalidated);
    assert_eq!(dom.outbox[&req_inv].status, RequestStatus::CancelRequested);

    // 4. Exhaust retry on t:fail_me -> OccurrenceStatus::Failed with both attempts preserved.
    let (occ_fail, req_fail1) = occ_req(&dom, &inst1, "t:fail_me");
    dom.submit_input("cmd:f1", "core:record_task_result", None, Value::map([("request_id", req_fail1.as_str().into()), ("status", "failed".into())])).unwrap();
    let (_, req_fail2) = occ_req(&dom, &inst1, "t:fail_me");
    dom.submit_input("cmd:f2", "core:record_task_result", None, Value::map([("request_id", req_fail2.as_str().into()), ("status", "failed".into())])).unwrap();
    assert_eq!(dom.instances[&inst1].occurrences[&occ_fail].status, OccurrenceStatus::Failed);
    assert_eq!(dom.outbox[&req_fail1].status, RequestStatus::Failed);
    assert_eq!(dom.outbox[&req_fail2].status, RequestStatus::Failed);

    // 5. Cancel inst2 explicitly -> InstanceStatus::Cancelled.
    dom.submit_input("cmd:cancel_inst", "core:cancel_instance", None, Value::map([("instance_id", inst2.as_str().into()), ("reason", "shutdown".into())])).unwrap();
    assert_eq!(dom.instances[&inst2].status, InstanceStatus::Cancelled);

    // Save & restore: EVERY status, outbox disposition, retry history, and state hash survives identically.
    let cp = dom.export_checkpoint();
    let saved_hash = dom.state_hash();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("dom", "w", 1), pack.clone(), &w.capabilities()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.state_hash(), saved_hash);
    assert_eq!(restored.outbox[&req_disp].status, RequestStatus::Dispatched);
    assert_eq!(restored.instances[&inst1].occurrences[&occ_cancel].status, OccurrenceStatus::Cancelled);
    assert_eq!(restored.outbox[&req_cancel].status, RequestStatus::CancelRequested);
    assert_eq!(restored.instances[&inst1].occurrences[&occ_inv].status, OccurrenceStatus::Invalidated);
    assert_eq!(restored.outbox[&req_inv].status, RequestStatus::CancelRequested);
    assert_eq!(restored.instances[&inst1].occurrences[&occ_fail].status, OccurrenceStatus::Failed);
    assert_eq!(restored.instances[&inst2].status, InstanceStatus::Cancelled);
    restored.check_invariants().unwrap();

    // 6. Spec 27.3 step 6: Reconcile pending/dispatched/cancel_requested requests against receiver's receipt store on restore.
    struct ReceiptStore {
        receipts: BTreeMap<String, nexus::Receipt>,
    }
    impl Provider for ReceiptStore {
        fn describe(&self) -> nexus::ServiceDescriptor {
            nexus::ServiceDescriptor::new("w", "mock", "1")
        }
        fn get_frontier(&self, _scope: &str) -> nexus::Result<nexus::Frontier> {
            Ok(nexus::Frontier { revision: nexus::Revision("r1".into()), cursor: 0, tick: 0 })
        }
        fn query_at(&self, _f: Option<&nexus::Frontier>, _q: &Value, _o: &Observer) -> nexus::Result<nexus::provider::ProjectionPage> {
            Ok(nexus::provider::ProjectionPage { frontier: self.get_frontier("world")?, items: vec![] })
        }
        fn read_events(&self, _scope: &str, after: nexus::Cursor, _through: Option<nexus::Cursor>, _f: &nexus::EventFilter, _o: &Observer, _l: usize) -> nexus::Result<nexus::provider::EventPage> {
            Ok(nexus::provider::EventPage { events: vec![], next_cursor: after, frontier: self.get_frontier("world")? })
        }
        fn submit(&mut self, _i: &nexus::Intent) -> nexus::Result<nexus::Receipt> {
            Err(nexus::NexusError::new(ErrorCode::Unsupported, "read-only"))
        }
        fn status(&self, op: &str) -> nexus::Result<nexus::Receipt> {
            self.receipts.get(op).cloned().ok_or_else(|| nexus::NexusError::new(ErrorCode::UnknownReference, "not found"))
        }
    }
    let store = ReceiptStore {
        receipts: BTreeMap::from([
            (req_disp.clone(), nexus::Receipt::new(&req_disp, nexus::Status::Completed)),
            (req_cancel.clone(), nexus::Receipt::new(&req_cancel, nexus::Status::Cancelled)),
        ]),
    };
    let mut rec_dom = OmenDomain::create_domain(DomainConfig::new("dom", "w", 1), pack, &w.capabilities()).unwrap();
    let reconciled = rec_dom.restore_and_reconcile(&cp, &store).unwrap();
    assert!(reconciled.contains(&(req_disp.clone(), RequestStatus::Completed)));
    assert!(reconciled.contains(&(req_cancel.clone(), RequestStatus::Cancelled)));
    assert_eq!(rec_dom.outbox[&req_disp].status, RequestStatus::Completed);
    assert_eq!(rec_dom.instances[&inst1].occurrences.values().find(|o| o.node_id == "t:disp").unwrap().status, OccurrenceStatus::Resolved);
    assert_eq!(rec_dom.outbox[&req_cancel].status, RequestStatus::Cancelled);
    assert_eq!(rec_dom.instances[&inst1].occurrences[&occ_cancel].status, OccurrenceStatus::Cancelled, "cancelled occurrence stays Cancelled");
    rec_dom.check_invariants().unwrap();
}

#[test]
fn om_r01_t3_binding_scopes_occurrence_arc_and_instance_survive_save_and_restore() {
    use omen::load;
    const PACK: &str = r#"{"pack_id": "t:scopes", "graphs": {"t:g": {
        "arcs": ["arc_a", "arc_b"],
        "roles": [
            {"id": "t:inst_r", "entity_type": "person", "mode": "dynamic", "binding_scope": "instance"},
            {"id": "t:arc_r", "entity_type": "person", "mode": "dynamic", "binding_scope": "arc"},
            {"id": "t:occ_r", "entity_type": "person", "mode": "dynamic", "binding_scope": "occurrence"}
        ],
        "nodes": [
            {"id": "t:a1", "arc_id": "arc_a", "roles": ["t:inst_r", "t:arc_r", "t:occ_r"], "priority": 30,
             "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:a2", "arc_id": "arc_a", "roles": ["t:inst_r", "t:arc_r", "t:occ_r"], "priority": 20,
             "eligibility": {"op": "tick_at_least", "tick": 2},
             "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:b1", "arc_id": "arc_b", "roles": ["t:inst_r", "t:arc_r", "t:occ_r"], "priority": 10,
             "eligibility": {"op": "tick_at_least", "tick": 2},
             "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
        ],
        "completion_condition": {"op": "lit", "value": "false"}
    }}}"#;

    let pack = load::content_pack(&nexus::json::parse(PACK).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    w.add_entity("p:1", "person", true);
    w.add_entity("p:2", "person", true);
    w.advance_tick(1);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom", "w", 1), pack.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();

    // Tick 1: t:a1 runs in arc_a, binding p:1 to all three scopes (fixed-order default picks p:1).
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].bindings["t:inst_r"].entities, vec!["p:1".to_string()]);
    assert!(!dom.instances[&inst].bindings.contains_key("t:arc_r"), "arc-scoped role must live in arc_bindings");
    assert!(!dom.instances[&inst].bindings.contains_key("t:occ_r"), "occurrence-scoped role must not persist on instance");
    assert_eq!(dom.instances[&inst].arc_bindings["arc_a"]["t:arc_r"].entities, vec!["p:1".to_string()]);

    // Checkpoint & restore BEFORE tick 2!
    let cp = dom.export_checkpoint();
    let saved_hash = dom.state_hash();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("dom", "w", 1), pack, &w.capabilities()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.state_hash(), saved_hash);
    assert_eq!(restored.instances[&inst].arc_bindings, dom.instances[&inst].arc_bindings);

    // Tick 2 on restored domain with a decision point that prefers the LAST candidate (p:2):
    // - t:inst_r stays p:1 in BOTH arc_a (t:a2) and arc_b (t:b1) (instance scope!)
    // - t:arc_r stays p:1 in arc_a (t:a2, same arc!) but binds p:2 in arc_b (t:b1, different arc!)
    // - t:occ_r binds p:2 in BOTH t:a2 and t:b1 (occurrence scope resolves fresh per occurrence!)
    restored.set_decision_point(|req: &DecisionRequest| match req {
        DecisionRequest::FillRole { candidates, .. } if !candidates.is_empty() => DecisionAnswer::Choose(candidates.len() - 1),
        _ => DecisionAnswer::Decline,
    });
    w.advance_tick(1);
    restored.process_epoch(&w, 10).unwrap();
    let bindings_of = |nid: &str| {
        restored.instances[&inst]
            .occurrences
            .values()
            .find(|o| o.node_id == nid)
            .unwrap()
            .bindings
            .clone()
    };
    let a2 = bindings_of("t:a2");
    let b1 = bindings_of("t:b1");
    assert_eq!(a2["t:inst_r"], vec!["p:1".to_string()], "instance scope kept across restore");
    assert_eq!(b1["t:inst_r"], vec!["p:1".to_string()], "instance scope shared across arcs");
    assert_eq!(a2["t:arc_r"], vec!["p:1".to_string()], "arc scope kept within arc_a across restore");
    assert_eq!(b1["t:arc_r"], vec!["p:2".to_string()], "arc scope independent in arc_b");
    assert_eq!(a2["t:occ_r"], vec!["p:2".to_string()], "occurrence scope resolved fresh in t:a2");
    assert_eq!(b1["t:occ_r"], vec!["p:2".to_string()], "occurrence scope resolved fresh in t:b1");
    assert_eq!(restored.instances[&inst].arc_bindings["arc_b"]["t:arc_r"].entities, vec!["p:2".to_string()]);
    restored.check_invariants().unwrap();
}
