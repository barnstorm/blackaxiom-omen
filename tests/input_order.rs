//! Spec 19.2 (tw 513): Input ordering with gateway sequence and recorded merge rule.
//! "Use provider event sequence for committed world events. Use the CNG gateway's durable input sequence for
//! independent host inputs. Define an explicit merge rule: at one frontier, apply world events in provider sequence,
//! then host inputs in gateway sequence, then deadline evaluation. Record this order. Reject or reconcile events
//! from an unknown world or incompatible history."

use nexus::{json, ErrorCode, Intent, NarrativeRunner, Observer, Provider, Status, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, InstanceStatus, OmenDomain, INPUT_MERGE_RULE};
use std::collections::BTreeMap;

#[test]
fn at_one_frontier_world_events_apply_in_provider_sequence_then_host_inputs_in_gateway_sequence_then_deadlines() {
    // Graph:
    // - t:work opens a world_action request with timeout_ticks = 2 (deadline at tick 2) and opens obligation t:duty
    //   on selection (deadline 2 ticks, broken on deadline).
    // - A second graph t:react is activated by world event `t:open_case` (schema_version 2 trigger) OR a node
    //   observes world event `t:ev_world` and opens an obligation that a queued host input disposes at the same frontier.
    let pack = load::content_pack(&json::parse(r#"{
        "pack_id": "t:merge_order",
        "graphs": {
            "t:g": {
                "nodes": [
                    {"id": "t:task", "kind": "host_task",
                     "timeout_ticks": 2,
                     "start_effects": [{"type": "request_host_task", "task": "t:do_work"}],
                     "outcomes": [{"id": "done", "when": {"op": "request_result_is", "value": "completed"}}]},
                    {"id": "t:watch_order", "kind": "observe",
                     "eligibility": {"op": "all", "args": [
                         {"op": "event_occurred", "event_type": "t:world_first"},
                         {"op": "event_occurred", "event_type": "t:host_second"}
                     ]},
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
                ],
                "obligations": [
                    {"id": "t:duty", "open_on": "t:task", "permitted_dispositions": ["settled"], "deadline_ticks": 2}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            }
        }
    }"#).unwrap()).unwrap();

    let mut world = ReferenceNarrativeWorld::new("w:order");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:order", "w:order", 1), pack, &world.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();

    // Tick 0: t:task selected (deadline_tick = 2) and obligation t:duty opened (deadline_tick = 2).
    let r0 = dom.process_epoch(&world, 16).unwrap();
    assert_eq!(r0.merge_rule, INPUT_MERGE_RULE);
    let req_id = dom.read_pending_requests(Some("host"))[0].request_id.clone();

    // Advance world to tick 2 (exact deadline tick!) and emit two world events (provider seq 1, 2).
    world.advance_tick(2);
    let wseq1 = world.emit_event("t:world_first", Value::map([]));
    let wseq2 = world.emit_event("t:world_second", Value::map([]));

    // Queue three host inputs into the gateway queue for this frontier (gateway seqs 1, 2, 3):
    // 1) host task completion at deadline tick (must beat the deadline — AT-26 holds under §19.2 order!)
    // 2) administrative disposal of t:duty at deadline tick (must beat obligation deadline!)
    // 3) external event t:host_second (applied after world events in gateway sequence!)
    let q1 = dom.enqueue_input(
        "cmd:task_done",
        "core:record_task_result",
        None,
        Value::map([("request_id", req_id.as_str().into()), ("status", "completed".into())]),
    ).unwrap();
    let q2 = dom.enqueue_input(
        "cmd:ob_done",
        "core:dispose_obligation",
        None,
        Value::map([
            ("instance_id", inst.as_str().into()),
            ("obligation_def_id", "t:duty".into()),
            ("disposition", "settled".into()),
            ("status", "fulfilled".into()),
        ]),
    ).unwrap();
    let q3 = dom.enqueue_input(
        "cmd:ext_ev",
        "core:ingest_external_event",
        None,
        Value::map([("event_type", "t:host_second".into()), ("world_id", "w:order".into())]),
    ).unwrap();

    assert_eq!(q1.status, Status::Queued);
    assert_eq!(q2.status, Status::Queued);
    assert_eq!(q3.status, Status::Queued);
    let g1 = q1.details.get("gateway_sequence").and_then(Value::as_int).unwrap() as u64;
    let g2 = q2.details.get("gateway_sequence").and_then(Value::as_int).unwrap() as u64;
    let g3 = q3.details.get("gateway_sequence").and_then(Value::as_int).unwrap() as u64;
    assert!(g1 < g2 && g2 < g3, "monotonic gateway sequences: {g1}, {g2}, {g3}");
    // Nothing mutated until process_epoch merges them at the frontier.
    assert_eq!(dom.outbox[&req_id].status, omen::RequestStatus::Pending);
    assert_eq!(dom.instances[&inst].obligations.values().next().unwrap().status, omen::ObligationStatus::Open);

    // Run epoch at tick 2: world events (wseq1, wseq2) -> host inputs (g1, g2, g3) -> deadlines.
    let r2 = dom.process_epoch(&world, 16).unwrap();
    assert_eq!(r2.merge_rule, INPUT_MERGE_RULE);
    assert_eq!(r2.merged_gateway_sequences, vec![g1, g2, g3]);

    // 1. Both the task result and obligation disposal beat the tick-2 deadline!
    let task_occ = dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:task").unwrap();
    assert_eq!(task_occ.status, omen::OccurrenceStatus::Resolved, "queued host input beat deadline (AT-26)");
    let ob = dom.instances[&inst].obligations.values().next().unwrap();
    assert_eq!(ob.status, omen::ObligationStatus::Fulfilled, "queued disposal beat obligation deadline");
    assert_eq!(ob.deadline_expired_tick, None, "obligation was disposed before deadline evaluation");

    // 2. t:watch_order saw both the world event and the queued external event and resolved!
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.node_id == "t:watch_order" && o.status == omen::OccurrenceStatus::Resolved));

    // 3. The merge order is explicitly recorded in the journal (epoch.merged) BEFORE the node/obligation events
    //    caused by the host inputs, recording exact world provider sequences and gateway sequences!
    let merged_ev = dom.journal.iter().find(|e| e.event_type == "epoch.merged").expect("epoch.merged journal record");
    assert_eq!(merged_ev.payload.get("merge_rule").and_then(Value::as_str), Some(INPUT_MERGE_RULE));
    assert_eq!(
        merged_ev.payload.get("world_event_sequences"),
        Some(&Value::List(vec![(wseq1 as i64).into(), (wseq2 as i64).into()]))
    );
    assert_eq!(
        merged_ev.payload.get("gateway_input_sequences"),
        Some(&Value::List(vec![(g1 as i64).into(), (g2 as i64).into(), (g3 as i64).into()]))
    );

    // 4. Verify journal order: task resolution (g1) preceded obligation disposal (g2) in gateway sequence!
    let pos_task = dom.journal.iter().position(|e| e.event_type == "node.resolved" && e.node_id.as_deref() == Some("t:task")).unwrap();
    let pos_ob = dom.journal.iter().position(|e| e.event_type == "obligation.disposed").unwrap();
    assert!(pos_task < pos_ob, "g1 ({pos_task}) must commit before g2 ({pos_ob})");

    // 5. Unknown world rejected without mutation.
    let bad_world = ReferenceNarrativeWorld::new("w:wrong");
    assert_eq!(dom.process_epoch(&bad_world, 10).unwrap_err().code, ErrorCode::IncompatibleVersion);
    dom.check_invariants().unwrap();
}

#[test]
fn defer_host_inputs_to_epoch_routes_provider_submit_and_narrative_runner_through_frontier_merge_and_survives_restore() {
    let pack = load::content_pack(&json::parse(r#"{
        "pack_id": "t:defer_pack",
        "graphs": {
            "t:g": {
                "nodes": [
                    {"id": "t:n", "kind": "narrative",
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            }
        }
    }"#).unwrap()).unwrap();
    let world = ReferenceNarrativeWorld::new("w:def");
    let mut cfg = DomainConfig::new("d:def", "w:def", 1);
    cfg.defer_host_inputs_to_epoch = true;

    let mut unbroken = OmenDomain::create_domain(cfg.clone(), pack.clone(), &world.capabilities()).unwrap();
    let intent = Intent {
        operation_id: "op:start".into(),
        issuer_id: "host".into(),
        actor_ref: None,
        action_type: "core:instantiate_graph".into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: Default::default(),
        execution_epoch: None,
        parameters: Value::map([("graph_id", "t:g".into())]),
    };
    let r = Provider::submit(&mut unbroken, &intent).unwrap();
    assert_eq!(r.status, Status::Queued, "defer_host_inputs_to_epoch queues Provider::submit");
    assert!(unbroken.instances.is_empty(), "not instantiated until process_epoch merges it");

    // Also queue a second instantiation via NarrativeRunner::submit_narrative_input.
    let r2 = NarrativeRunner::submit_narrative_input(
        &mut unbroken,
        "op:start2",
        "core:instantiate_graph",
        Value::map([("graph_id", "t:g".into())]),
    ).unwrap();
    assert_eq!(r2.status, Status::Queued);

    // Save/restore with queued inputs in flight; restored run matches unbroken run hash for hash!
    let cp = unbroken.export_checkpoint();
    let mut restored = OmenDomain::create_domain(cfg, pack, &world.capabilities()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.pending_gateway_input_count(), 2);

    // Run both through process_epoch and compare state hashes.
    let _ = unbroken.process_epoch(&world, 16).unwrap();
    let _ = restored.process_epoch(&world, 16).unwrap();
    assert_eq!(unbroken.instances.len(), 2);
    assert_eq!(restored.state_hash(), unbroken.state_hash());
    assert!(restored.instances.values().all(|i| i.status == InstanceStatus::Running));
    // And Observer::unrestricted query works cleanly.
    let _ = restored.observer_view(&Observer::unrestricted("host"));
    restored.check_invariants().unwrap();
}
