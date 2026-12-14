//! A node's timeout and its invalidation rule, loaded from data and acting at run time (spec 8: "timeout | Logical
//! deadline and permitted disposition", "invalidation | Condition expression and applicable lifecycle states"; 12:
//! "Expired | Logical deadline and expiry rule succeed", "Invalidated | Required condition becomes impossible or
//! invalidation rule succeeds"; 12.2; AT-25, AT-26).

use nexus::{json, ErrorCode, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, ContentPack, DomainConfig, OccurrenceStatus, OmenDomain, RequestStatus};
use std::collections::BTreeMap;

fn pack(nodes: &str) -> nexus::Result<ContentPack> {
    let text = format!(
        r#"{{"pack_id": "t:pack", "graphs": {{"t:g": {{"nodes": {nodes}, "completion_condition": {{"op": "lit", "value": "false"}}}}}}}}"#
    );
    load::content_pack(&json::parse(&text).expect("test JSON parses"))
}

/// A node that asks the world for something and waits for the answer, holding the key `t:k`.
fn ask(extra: &str) -> String {
    format!(
        r#"{{"id": "t:ask", "kind": "world_action", "priority": 50, "exclusion_keys": ["t:k"],
            "start_effects": [{{"type": "request_world_action", "action": "t:do"}}],
            "outcomes": [{{"id": "done", "when": {{"op": "request_result_is", "value": "completed"}}, "order": 1}},
                         {{"id": "refused", "when": {{"op": "request_result_is", "value": "failed"}}, "order": 2}},
                         {{"id": "gave_up", "when": {{"op": "lit", "value": "false"}}, "order": 3,
                           "effects": [{{"type": "set_gate", "gate": "t:fallback"}}]}}]{extra}}}"#
    )
}

/// A node that wants the same key and is selected once it is free.
const WAIT: &str = r#"{"id": "t:wait", "priority": 10, "exclusion_keys": ["t:k"], "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}"#;

fn domain(p: ContentPack, w: &ReferenceNarrativeWorld) -> OmenDomain {
    OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).expect("valid pack")
}

fn occ<'a>(dom: &'a OmenDomain, inst: &str, node: &str) -> &'a omen::Occurrence {
    dom.instances[inst].occurrences.values().find(|o| o.node_id == node).unwrap_or_else(|| panic!("no occurrence of {node}"))
}

fn request_of(dom: &OmenDomain, inst: &str, node: &str) -> omen::ExternalRequest {
    dom.outbox[&occ(dom, inst, node).request_ids[0]].clone()
}

fn result(dom: &mut OmenDomain, cmd: &str, request_id: &str, status: &str) -> nexus::Result<nexus::Receipt> {
    dom.submit_input(cmd, "core:record_task_result", None, Value::map([("request_id", request_id.into()), ("status", status.into())]))
}

fn journal_types(dom: &OmenDomain) -> Vec<String> {
    dom.journal.iter().map(|e| e.event_type.clone()).collect()
}

#[test]
fn a_timeout_loaded_from_data_expires_the_occurrence_at_its_deadline_and_releases_what_it_held() {
    let p = pack(&format!(r#"[{}, {WAIT}]"#, ask(r#", "timeout_ticks": 2"#))).unwrap();
    assert_eq!(p.graphs["t:g"].nodes["t:ask"].timeout_ticks, Some(2));
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut dom = domain(p, &w);
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();

    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").deadline_tick, Some(2));
    assert_eq!(request_of(&dom, &inst, "t:ask").deadline_tick, Some(2), "the request carries the occurrence's deadline (spec 16)");
    // Tick 1: before the deadline, the occurrence waits and holds the key; the other node is deferred for it.
    w.advance_tick(1);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Active);
    assert!(r.deferred.iter().any(|(_, n, why)| n == "t:wait" && why == "EXCLUSION_RESERVED"), "{r:?}");
    // Tick 2: the deadline. The occurrence expires, its request with it, the key is released and the waiting node
    // is selected in the same epoch (deadlines are processed before selection, spec 19.1 steps 5 to 7).
    w.advance_tick(1);
    let r = dom.process_epoch(&w, 10).unwrap();
    let o = occ(&dom, &inst, "t:ask");
    assert_eq!((o.status, o.outcome_id.clone()), (OccurrenceStatus::Expired, None));
    let req = request_of(&dom, &inst, "t:ask");
    assert_eq!(req.status, RequestStatus::Expired);
    assert!(!dom.reservations.values().any(|owner| *owner == o.occurrence_id));
    assert_eq!(r.occurrences_selected, 1);
    assert_eq!(occ(&dom, &inst, "t:wait").status, OccurrenceStatus::Resolved);
    let expired = dom.journal.iter().find(|e| e.event_type == "node.expired").expect("the expiry is in the journal");
    assert_eq!(expired.payload.get("deadline_tick"), Some(&Value::Int(2)));
    assert!(dom.read_pending_requests(Some("world")).is_empty(), "an expired request is not pending");

    // The world answers late: the result is recorded, the expired occurrence is unchanged (AT-25).
    let before = occ(&dom, &inst, "t:ask").clone();
    result(&mut dom, "cmd:late", &req.request_id, "completed").unwrap();
    assert_eq!(*occ(&dom, &inst, "t:ask"), before);
    assert_eq!(journal_types(&dom).last().map(String::as_str), Some("request.late_result"));
    dom.check_invariants().unwrap();
}

#[test]
fn a_timeout_outcome_is_the_disposition_the_deadline_commits_with_its_effects() {
    let p = pack(&format!(r#"[{}]"#, ask(r#", "timeout_ticks": 1, "timeout_outcome": "gave_up""#))).unwrap();
    assert_eq!(p.graphs["t:g"].nodes["t:ask"].timeout_outcome.as_deref(), Some("gave_up"));
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut dom = domain(p, &w);
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert!(!dom.instances[&inst].active_gates.contains("t:fallback"));
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    let o = occ(&dom, &inst, "t:ask");
    assert_eq!((o.status, o.outcome_id.as_deref()), (OccurrenceStatus::Expired, Some("gave_up")));
    assert!(dom.instances[&inst].active_gates.contains("t:fallback"), "the outcome's effects are committed with it");
    let expired = dom.journal.iter().find(|e| e.event_type == "node.expired").unwrap();
    assert_eq!(expired.payload.get("outcome"), Some(&Value::from("gave_up")));

    // The disposition must be an outcome of the node, and the deadline a positive number of ticks.
    let p = pack(&format!(r#"[{}]"#, ask(r#", "timeout_ticks": 1, "timeout_outcome": "t:nonesuch""#))).unwrap();
    let report = OmenDomain::validate_content(&p);
    assert!(report.diagnostics.iter().any(|d| d.code == "UNKNOWN_REFERENCE" && d.definition_id == "t:ask"), "{:?}", report.diagnostics);
    for bad in [r#", "timeout_ticks": 0"#, r#", "timeout_ticks": -3"#, r#", "timeout_ticks": "soon""#, r#", "timeout_outcome": "gave_up""#] {
        let err = pack(&format!(r#"[{}]"#, ask(bad))).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidSchema, "{bad}: {}", err.message);
    }
}

#[test]
fn at26_at_the_deadline_tick_an_input_committed_before_the_epoch_wins_over_the_deadline() {
    // Spec 12.2: "The default precedence is committed input sequence before deadline processing at that frontier."
    // Two instances of a node with no exclusion key, both selected at tick 0 with the deadline 2.
    let p = pack(&format!(r#"[{}]"#, ask(r#", "timeout_ticks": 2"#).replace(r#""exclusion_keys": ["t:k"],"#, ""))).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut dom = domain(p, &w);
    let first = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    let second = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:2").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!((occ(&dom, &first, "t:ask").deadline_tick, occ(&dom, &second, "t:ask").deadline_tick), (Some(2), Some(2)));
    // Tick 2. The first's result is committed at this frontier before the epoch; the second's after it.
    w.advance_tick(2);
    let req1 = request_of(&dom, &first, "t:ask").request_id;
    result(&mut dom, "cmd:r1", &req1, "completed").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req2 = request_of(&dom, &second, "t:ask").request_id;
    result(&mut dom, "cmd:r2", &req2, "completed").unwrap();
    let o1 = occ(&dom, &first, "t:ask");
    assert_eq!((o1.status, o1.outcome_id.as_deref()), (OccurrenceStatus::Resolved, Some("done")), "the input came first");
    let o2 = occ(&dom, &second, "t:ask");
    assert_eq!((o2.status, o2.outcome_id.clone()), (OccurrenceStatus::Expired, None), "the deadline came first");
    let expired: Vec<Option<String>> = dom.journal.iter().filter(|e| e.event_type == "node.expired").map(|e| e.occurrence_id.clone()).collect();
    assert_eq!(expired, vec![Some(o2.occurrence_id.clone())]);
    assert_eq!(journal_types(&dom).last().map(String::as_str), Some("request.late_result"));
    assert_eq!(request_of(&dom, &second, "t:ask").status, RequestStatus::Expired);
}

#[test]
fn a_deadline_after_a_named_event_starts_when_the_event_is_committed() {
    let p = pack(&format!(r#"[{}]"#, ask(r#", "timeout_ticks": 2, "timeout_after_event": "t:alarm""#))).unwrap();
    assert_eq!(p.graphs["t:g"].nodes["t:ask"].timeout_after_event.as_deref(), Some("t:alarm"));
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut dom = domain(p, &w);
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").deadline_tick, None, "no deadline until the event");
    w.advance_tick(5);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Active);
    // The alarm at tick 6: the deadline is two ticks after it.
    w.advance_tick(1);
    w.emit_event("t:alarm", Value::map([]));
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").deadline_tick, Some(8));
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Active);
    // A second alarm does not move a deadline already set.
    w.emit_event("t:alarm", Value::map([]));
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Expired);
    // The deadline survives a checkpoint.
    let cp = dom.export_checkpoint();
    let mut back = domain(pack(&format!(r#"[{}]"#, ask(r#", "timeout_ticks": 2, "timeout_after_event": "t:alarm""#))).unwrap(), &w);
    back.restore_checkpoint(&cp).unwrap();
    assert_eq!(occ(&back, &inst, "t:ask").deadline_tick, Some(8));
    // An event named with no ticks is not a timeout.
    assert_eq!(pack(&format!(r#"[{}]"#, ask(r#", "timeout_after_event": "t:alarm""#))).unwrap_err().code, ErrorCode::InvalidSchema);
}

#[test]
fn an_invalidation_rule_loaded_from_data_invalidates_an_occurrence_in_the_states_it_names() {
    let rule = |states: &str| ask(&format!(r#", "invalidation": {{"when": {{"op": "fact_equals", "key": "t:called_off", "value": true}}{states}}}"#));
    let p = pack(&format!(r#"[{}, {WAIT}]"#, rule(r#", "states": ["active"]"#))).unwrap();
    let inv = p.graphs["t:g"].nodes["t:ask"].invalidation.clone().unwrap();
    assert_eq!(inv.states, vec![OccurrenceStatus::Active]);
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut dom = domain(p, &w);
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    // Unknown (the fact is absent) and false do not invalidate (spec 9.1: unknown authorizes nothing).
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    w.set_fact("t:called_off", false.into());
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Active);
    // True: the occurrence is invalidated, its key released, its request asked to be cancelled (not assumed undone,
    // spec 12.2), and the waiting node selected.
    w.set_fact("t:called_off", true.into());
    let r = dom.process_epoch(&w, 10).unwrap();
    let o = occ(&dom, &inst, "t:ask").clone();
    assert_eq!((o.status, o.outcome_id.clone()), (OccurrenceStatus::Invalidated, None));
    assert_eq!(request_of(&dom, &inst, "t:ask").status, RequestStatus::CancelRequested);
    assert_eq!(r.occurrences_selected, 1);
    assert_eq!(occ(&dom, &inst, "t:wait").status, OccurrenceStatus::Resolved);
    let ev = dom.journal.iter().find(|e| e.event_type == "node.invalidated").expect("journal");
    assert_eq!(ev.occurrence_id.as_deref(), Some(o.occurrence_id.as_str()));
    // The world had done it anyway: the result is recorded as late, the occurrence stays invalidated.
    let req = request_of(&dom, &inst, "t:ask").request_id;
    result(&mut dom, "cmd:late", &req, "completed").unwrap();
    assert_eq!(*occ(&dom, &inst, "t:ask"), o);
    assert_eq!(journal_types(&dom).last().map(String::as_str), Some("request.late_result"));
    assert_eq!(request_of(&dom, &inst, "t:ask").status, RequestStatus::Completed, "what the world did is kept on the request");
    dom.check_invariants().unwrap();

    // A rule for suspended occurrences leaves an active one alone; with no states named it applies to every state
    // an occurrence can leave.
    let p = pack(&format!(r#"[{}]"#, rule(r#", "states": ["suspended"]"#))).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    w.set_fact("t:called_off", true.into());
    let mut dom = domain(p, &w);
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Active);
    let p = pack(&format!(r#"[{}]"#, rule(""))).unwrap();
    assert_eq!(p.graphs["t:g"].nodes["t:ask"].invalidation.clone().unwrap().states, vec![OccurrenceStatus::Selected, OccurrenceStatus::Active, OccurrenceStatus::Suspended]);

    // A terminal state, or one that is not a state, is not content.
    for states in [r#", "states": ["resolved"]"#, r#", "states": ["sleeping"]"#, r#", "states": "active""#] {
        assert_eq!(pack(&format!(r#"[{}]"#, rule(states))).unwrap_err().code, ErrorCode::InvalidSchema, "{states}");
    }
    assert_eq!(pack(&format!(r#"[{}]"#, ask(r#", "invalidation": {"states": ["active"]}"#))).unwrap_err().code, ErrorCode::InvalidSchema);
}

#[test]
fn om_r02_t1_configurable_late_result_policies_before_at_and_after_deadline() {
    use omen::schema::LateResultPolicy;

    let make_pack = |graph_policy: &str, node_policy: &str| {
        let text = format!(
            r#"{{
                "pack_id": "t:late_pack",
                "graphs": {{
                    "t:g": {{
                        {graph_policy}
                        "nodes": [
                            {{
                                "id": "t:ask",
                                "kind": "world_action",
                                "timeout_ticks": 2,
                                {node_policy}
                                "start_effects": [{{"type": "request_world_action", "action": "t:do"}}],
                                "outcomes": [{{"id": "done", "when": {{"op": "request_result_is", "value": "completed"}}, "order": 1}}]
                            }},
                            {{
                                "id": "t:followup",
                                "kind": "narrative",
                                "eligibility": {{"op": "gate_active", "gate_id": "t:late_gate"}},
                                "outcomes": [{{"id": "handled", "when": {{"op": "lit", "value": "true"}}, "order": 1}}]
                            }}
                        ],
                        "completion_condition": {{"op": "lit", "value": "false"}}
                    }}
                }}
            }}"#
        );
        load::content_pack(&json::parse(&text).unwrap())
    };

    // Exercise each policy at three timings:
    //   0 = before deadline (tick 1)
    //   1 = at deadline before epoch (tick 2, input beats deadline per spec 12.2)
    //   2 = at deadline after epoch (tick 2, expired -> late result)
    //   3 = after deadline (tick 4 -> late result)
    enum PolicyCase {
        JournalOnly,
        SetGate,
        EstablishAssertion,
        Compensate,
    }
    let cases = [
        (PolicyCase::JournalOnly, "", r#""late_result_policy": "journal_only","#, LateResultPolicy::JournalOnly),
        (
            PolicyCase::SetGate,
            "",
            r#""late_result_policy": {"kind": "set_gate", "gate": "t:late_gate"},"#,
            LateResultPolicy::SetGate { gate_id: "t:late_gate".into() },
        ),
        (
            PolicyCase::EstablishAssertion,
            r#""late_result_policy": {"kind": "establish_assertion", "proposition": "t:arrived_late", "perspective": "narrator"},"#,
            "",
            LateResultPolicy::EstablishAssertion { proposition: "t:arrived_late".into(), perspective: "narrator".into() },
        ),
        (
            PolicyCase::Compensate,
            "",
            r#""late_result_policy": {"kind": "compensate", "target_adapter": "world", "action": "t:undo_do", "parameters": {"reason": "late"}},"#,
            LateResultPolicy::Compensate {
                target_adapter: "world".into(),
                action_type: "t:undo_do".into(),
                parameters: Value::map([("reason", "late".into())]),
            },
        ),
    ];

    for (kind, graph_pol, node_pol, expected_pol) in &cases {
        let p = make_pack(graph_pol, node_pol).expect("valid late_result_policy pack");
        if !node_pol.is_empty() {
            assert_eq!(p.graphs["t:g"].nodes["t:ask"].late_result_policy.as_ref(), Some(expected_pol));
        } else {
            assert_eq!(p.graphs["t:g"].late_result_policy.as_ref(), Some(expected_pol));
        }

        for timing in 0..4 {
            let mut w = ReferenceNarrativeWorld::new("w");
            let mut dom = domain(p.clone(), &w);
            let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
            dom.process_epoch(&w, 10).unwrap();
            let req_id = request_of(&dom, &inst, "t:ask").request_id;

            match timing {
                0 => {
                    // Before deadline (tick 1).
                    w.advance_tick(1);
                    result(&mut dom, "cmd:res", &req_id, "completed").unwrap();
                    dom.process_epoch(&w, 10).unwrap();
                    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Resolved);
                    assert!(dom.journal.iter().all(|e| e.event_type != "request.late_result"));
                    assert!(!dom.instances[&inst].active_gates.contains("t:late_gate"));
                    assert!(dom.instances[&inst].assertions.is_empty());
                    assert_eq!(dom.outbox.len(), 1);
                }
                1 => {
                    // At deadline tick (tick 2), input committed BEFORE epoch -> input wins.
                    w.advance_tick(2);
                    result(&mut dom, "cmd:res", &req_id, "completed").unwrap();
                    dom.process_epoch(&w, 10).unwrap();
                    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Resolved);
                    assert!(dom.journal.iter().all(|e| e.event_type != "request.late_result"));
                    assert_eq!(dom.outbox.len(), 1);
                }
                2 | 3 => {
                    // Timing 2: at deadline tick (2), epoch expires occurrence first, then late result arrives at tick 2.
                    // Timing 3: after deadline (tick 4), late result arrives on a later tick.
                    w.advance_tick(2);
                    dom.process_epoch(&w, 10).unwrap();
                    assert_eq!(occ(&dom, &inst, "t:ask").status, OccurrenceStatus::Expired);
                    if timing == 3 {
                        w.advance_tick(2);
                        dom.process_epoch(&w, 10).unwrap();
                    }
                    let before_occ = occ(&dom, &inst, "t:ask").clone();
                    result(&mut dom, "cmd:late", &req_id, "completed").unwrap();
                    // Terminal occurrence is NEVER overwritten under any policy.
                    assert_eq!(*occ(&dom, &inst, "t:ask"), before_occ);
                    assert!(dom.journal.iter().any(|e| e.event_type == "request.late_result"));

                    match kind {
                        PolicyCase::JournalOnly => {
                            assert!(!dom.instances[&inst].active_gates.contains("t:late_gate"));
                            assert!(dom.instances[&inst].assertions.is_empty());
                            assert_eq!(dom.outbox.len(), 1);
                        }
                        PolicyCase::SetGate => {
                            assert!(dom.instances[&inst].active_gates.contains("t:late_gate"));
                            dom.process_epoch(&w, 10).unwrap();
                            assert_eq!(occ(&dom, &inst, "t:followup").status, OccurrenceStatus::Resolved);
                        }
                        PolicyCase::EstablishAssertion => {
                            assert!(dom.instances[&inst].assertions.values().any(|a| a.proposition == "t:arrived_late" && a.active));
                            let late_eid = dom.journal.iter().find(|e| e.event_type == "request.late_result").unwrap().event_id.clone();
                            let ass_ev = dom.journal.iter().find(|e| e.event_type == "assertion.established").unwrap();
                            assert!(ass_ev.cause_event_refs.contains(&late_eid), "assertion must cite late result event");
                        }
                        PolicyCase::Compensate => {
                            let comp = dom.outbox.values().find(|r| r.action_type == "t:undo_do").expect("compensating request queued");
                            assert_ne!(comp.request_id, req_id);
                            assert_eq!(comp.correlation_id, inst);
                            assert_eq!(comp.status, RequestStatus::Pending);
                            assert_eq!(comp.parameters.get("reason"), Some(&Value::from("late")));
                            let late_ev = dom.journal.iter().find(|e| e.event_type == "request.late_result").unwrap();
                            assert_eq!(late_ev.payload.get("compensation_request_id"), Some(&Value::from(comp.request_id.as_str())));
                        }
                    }
                    dom.check_invariants().unwrap();
                }
                _ => unreachable!(),
            }
        }
    }

    // DomainConfig fallback applies when graph and node omit late_result_policy, and node overrides graph.
    let plain = make_pack("", "").unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.late_result_policy = LateResultPolicy::SetGate { gate_id: "t:late_gate".into() };
    let mut dom = OmenDomain::create_domain(cfg, plain, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req_id = request_of(&dom, &inst, "t:ask").request_id;
    w.advance_tick(2);
    dom.process_epoch(&w, 10).unwrap();
    result(&mut dom, "cmd:late", &req_id, "completed").unwrap();
    assert!(dom.instances[&inst].active_gates.contains("t:late_gate"));

    // Malformed late_result_policy is refused with InvalidSchema.
    assert_eq!(make_pack("", r#""late_result_policy": "explode","#).unwrap_err().code, ErrorCode::InvalidSchema);
    assert_eq!(make_pack("", r#""late_result_policy": {"kind": "compensate"},"#).unwrap_err().code, ErrorCode::InvalidSchema);
}
