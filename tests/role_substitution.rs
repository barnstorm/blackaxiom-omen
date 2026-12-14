//! Role substitution failure policy, replacement eligibility checks, and in-flight irreversible request guard
//! (OM-R01.T1; spec 8 "failure_policy | Retry, suspend, substitute, fail, or invalidate"; spec 11 "Do not substitute
//! an entity after an irreversible request has been dispatched. Resolve or cancel that request first.").

use nexus::{json, ErrorCode, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, FailurePolicy, OccurrenceStatus, OmenDomain, RequestStatus};
use std::collections::BTreeMap;

const SUB_PACK: &str = r#"{
    "pack_id": "t:sub",
    "graphs": {
        "t:g": {
            "arcs": ["main"],
            "roles": [
                {"id": "t:leader", "entity_type": "person", "mode": "fixed", "entity": "p:leader"},
                {"id": "t:courier", "entity_type": "person", "mode": "dynamic",
                 "distinct_from": ["t:leader"], "required_fact": "t:knows_route",
                 "replacement_allowed": true, "binding_scope": "instance",
                 "hold": {"refuses": ["core:deactivate_individual"], "reason": "carrying dispatch"}}
            ],
            "nodes": [
                {
                    "id": "t:deliver",
                    "arc_id": "main",
                    "kind": "world_action",
                    "roles": ["t:leader", "t:courier"],
                    "failure_policy": {"kind": "substitute", "role": "t:courier", "max_substitutions": 2},
                    "start_effects": [{"type": "request_world_action", "action": "t:carry", "actor": "t:courier"}],
                    "outcomes": [{"id": "delivered", "when": {"op": "request_result_is", "value": "completed"}, "order": 1}]
                }
            ],
            "completion_condition": {"op": "outcome_is", "node": "t:deliver", "outcome": "delivered"}
        }
    }
}"#;

#[test]
fn om_r01_t1_failure_policy_substitute_respects_eligibility_distinctness_scope_holds_and_history() {
    let pack = load::content_pack(&json::parse(SUB_PACK).unwrap()).unwrap();
    assert_eq!(
        pack.graphs["t:g"].nodes["t:deliver"].failure_policy,
        FailurePolicy::Substitute { role: "t:courier".into(), max_substitutions: 2 }
    );

    let mut w = ReferenceNarrativeWorld::new("w");
    w.add_entity("p:leader", "person", true);
    w.add_entity("p:c1", "person", true);
    w.add_entity("p:c2_no_fact", "person", true); // lacks required_fact!
    w.add_entity("p:c3_unavail", "person", false); // unavailable!
    w.add_entity("p:c4_ok", "person", true);
    w.add_entity("animal:dog", "animal", true); // wrong entity_type!
    w.set_belief("p:leader", "t:knows_route", true); // distinct_from forbids leader!
    w.set_belief("p:c1", "t:knows_route", true);
    w.set_belief("p:c3_unavail", "t:knows_route", true);
    w.set_belief("p:c4_ok", "t:knows_route", true);
    w.set_belief("animal:dog", "t:knows_route", true);

    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    dom.process_epoch(&w, 10).unwrap();

    // First attempt binds p:c1.
    let occ_id = dom.instances[&inst].occurrences.values().next().unwrap().occurrence_id.clone();
    assert_eq!(dom.instances[&inst].bindings["t:courier"].entities, vec!["p:c1".to_string()]);
    let req1 = dom.instances[&inst].occurrences[&occ_id].request_ids[0].clone();
    assert_eq!(dom.outbox[&req1].parameters.get("actor_id"), Some(&Value::from("p:c1")));

    // First attempt fails -> FailurePolicy::Substitute skips p:leader (distinct_from), p:c2_no_fact (no fact),
    // p:c3_unavail (unavailable), animal:dog (wrong type) and substitutes p:c4_ok!
    dom.submit_input_at_frontier(
        "cmd:fail1",
        "core:record_task_result",
        None,
        None,
        Value::map([("request_id", req1.as_str().into()), ("status", "failed".into())]),
        &w,
    )
    .unwrap();
    let occ = &dom.instances[&inst].occurrences[&occ_id];
    assert_eq!(occ.status, OccurrenceStatus::Active);
    assert_eq!(occ.bindings["t:courier"], vec!["p:c4_ok".to_string()]);
    assert_eq!(occ.request_ids.len(), 2);
    let req2 = occ.request_ids[1].clone();
    assert_eq!(dom.outbox[&req2].attempt, 2);
    assert_eq!(dom.outbox[&req2].parameters.get("actor_id"), Some(&Value::from("p:c4_ok")));
    // Binding record preserves replacement_history and moves the hold.
    let rec = &dom.instances[&inst].bindings["t:courier"];
    assert_eq!(rec.entities, vec!["p:c4_ok".to_string()]);
    assert_eq!(rec.replacement_history.len(), 1);
    assert_eq!(rec.replacement_history[0].0, vec!["p:c1".to_string()]);
    assert_eq!(rec.replacement_history[0].1, vec!["p:c4_ok".to_string()]);
    assert!(dom.holds.values().any(|(_, r, e)| r == "t:courier" && e == "p:c4_ok"));
    assert!(!dom.holds.values().any(|(_, r, e)| r == "t:courier" && e == "p:c1"));

    // Second attempt succeeds -> resolves cleanly.
    dom.submit_input_at_frontier(
        "cmd:ok2",
        "core:record_task_result",
        None,
        None,
        Value::map([("request_id", req2.as_str().into()), ("status", "completed".into())]),
        &w,
    )
    .unwrap();
    assert_eq!(dom.instances[&inst].occurrences[&occ_id].status, OccurrenceStatus::Resolved);
    dom.check_invariants().unwrap();
}

#[test]
fn om_r01_t1_replace_binding_enforces_eligibility_replacement_policy_and_in_flight_irreversible_guard() {
    let pack = load::content_pack(&json::parse(SUB_PACK).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    w.add_entity("p:leader", "person", true);
    w.add_entity("p:c1", "person", true);
    w.add_entity("p:c2_no_fact", "person", true);
    w.add_entity("p:c3_unavail", "person", false);
    w.add_entity("p:c4_ok", "person", true);
    w.add_entity("animal:dog", "animal", true);
    w.set_belief("p:c1", "t:knows_route", true);
    w.set_belief("p:c3_unavail", "t:knows_route", true);
    w.set_belief("p:c4_ok", "t:knows_route", true);
    w.set_belief("animal:dog", "t:knows_route", true);

    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let occ_id = dom.instances[&inst].occurrences.values().next().unwrap().occurrence_id.clone();
    let req1 = dom.instances[&inst].occurrences[&occ_id].request_ids[0].clone();

    // 1. Dispatch request -> substituting t:courier while an irreversible request is dispatched MUST be refused (spec 11)!
    dom.submit_input("cmd:disp", "core:record_request_dispatched", None, Value::map([("request_id", req1.as_str().into())])).unwrap();
    assert_eq!(dom.outbox[&req1].status, RequestStatus::Dispatched);
    let err = dom
        .submit_input_at_frontier(
            "cmd:sub_inflight",
            "core:replace_binding",
            None,
            None,
            Value::map([("instance_id", inst.as_str().into()), ("role_id", "t:courier".into()), ("entity_id", "p:c4_ok".into()), ("cause", "swap".into())]),
            &w,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidTransition, "must forbid substitution while request is dispatched: {}", err.message);

    // 2. Cancel occurrence (ending the in-flight request via CancelRequested -> Cancelled) -> now substitution is permitted,
    //    but invalid candidates (wrong entity_type, unavailable, missing required_fact, distinct_from) are ALL refused!
    dom.submit_input(
        "cmd:cancel_occ",
        "core:cancel_occurrence",
        None,
        Value::map([("instance_id", inst.as_str().into()), ("occurrence_id", occ_id.as_str().into())]),
    )
    .unwrap();
    dom.submit_input("cmd:req_cancelled", "core:record_task_result", None, Value::map([("request_id", req1.as_str().into()), ("status", "cancelled".into())])).unwrap();

    for (cid, bad_ent) in [
        ("cmd:bad_type", "animal:dog"),
        ("cmd:bad_avail", "p:c3_unavail"),
        ("cmd:bad_fact", "p:c2_no_fact"),
        ("cmd:bad_distinct", "p:leader"),
    ] {
        let err = dom
            .submit_input_at_frontier(
                cid,
                "core:replace_binding",
                None,
                None,
                Value::map([("instance_id", inst.as_str().into()), ("role_id", "t:courier".into()), ("entity_id", bad_ent.into()), ("cause", "bad".into())]),
                &w,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PreconditionFailed, "candidate {bad_ent} must fail PreconditionFailed: {}", err.message);
    }

    // 3. Valid candidate p:c4_ok succeeds and updates replacement_history.
    dom.submit_input_at_frontier(
        "cmd:good_swap",
        "core:replace_binding",
        None,
        None,
        Value::map([("instance_id", inst.as_str().into()), ("role_id", "t:courier".into()), ("entity_id", "p:c4_ok".into()), ("cause", "relief".into())]),
        &w,
    )
    .unwrap();
    assert_eq!(dom.instances[&inst].bindings["t:courier"].entities, vec!["p:c4_ok".to_string()]);
    assert_eq!(dom.instances[&inst].bindings["t:courier"].replacement_history.len(), 1);
    dom.check_invariants().unwrap();
}
