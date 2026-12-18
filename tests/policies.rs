//! Spec 13 (tw 548): Narrative control policies — graph/arc/node hierarchy (most specific explicit policy),
//! parent hard constraints holding over descendants, node policy unable to override provider/profile denial,
//! milestone evaluation boundary recording MILESTONE_BLOCKED + fallback, and scripted alternate disposition on
//! unsatisfied external prerequisites. (Directed planner remains UNSUPPORTED: specified in 13, not built.)

use nexus::{json, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, ControlPolicy, DomainConfig, InstanceStatus, OccurrenceStatus, OmenDomain};
use std::collections::BTreeMap;

#[test]
fn policy_hierarchy_parent_hard_constraints_and_provider_denial_hold_across_graph_arc_and_node() {
    // Graph default_policy = emergent; arc a:quiet = observational; node t:override in a:quiet = hybrid.
    // 1. Most-specific policy applies: t:inherit_obs inherits a:quiet's Observational; t:override overrides to Hybrid.
    let bad = load::content_pack(&json::parse(r#"{
        "pack_id": "t:pol_hier",
        "graphs": {"t:g": {
            "arcs": ["a:quiet", "a:active"],
            "default_policy": "emergent",
            "arc_policies": {"a:quiet": "observational"},
            "nodes": [
                {"id": "t:inherit_obs", "arc_id": "a:quiet", "kind": "world_action",
                 "start_effects": [{"type": "request_world_action", "action": "t:act"}]},
                {"id": "t:override", "arc_id": "a:quiet", "kind": "world_action", "policy": "hybrid",
                 "start_effects": [{"type": "request_world_action", "action": "t:act"}]}
            ]
        }}
    }"#).unwrap()).unwrap();
    assert_eq!(bad.graphs["t:g"].nodes["t:inherit_obs"].policy, ControlPolicy::Observational);
    assert_eq!(bad.graphs["t:g"].nodes["t:override"].policy, ControlPolicy::Hybrid);
    let rep = OmenDomain::validate_content(&bad);
    assert!(!rep.valid);
    assert!(rep.diagnostics.iter().any(|d| d.definition_id == "t:inherit_obs" && d.code == "POLICY_VIOLATION"));
    assert!(!rep.diagnostics.iter().any(|d| d.definition_id == "t:override" && d.code == "POLICY_VIOLATION"));

    // 2. Parent hard constraint (graph/instance scope) remains in force for all descendant arcs/nodes even when
    //    the descendant declares its own explicit policy.
    // 3. A node policy (hybrid) cannot grant world actions denied by the domain's observational_profile!
    let good = load::content_pack(&json::parse(r#"{
        "pack_id": "t:pol_parent",
        "graphs": {"t:g": {
            "arcs": ["a:one"],
            "default_policy": "emergent",
            "arc_policies": {"a:one": "hybrid"},
            "nodes": [
                {"id": "t:child", "arc_id": "a:one", "kind": "world_action", "policy": "hybrid",
                 "start_effects": [{"type": "request_world_action", "action": "t:act"}],
                 "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]}
            ],
            "constraints": [
                {"id": "t:parent_lock", "scope": "instance", "hard": true, "reason_code": "PARENT_LOCK",
                 "condition": {"op": "fact_equals", "key": "t:lock", "value": true}}
            ],
            "completion_condition": {"op": "lit", "value": "false"}
        }}
    }"#).unwrap()).unwrap();

    let mut w = ReferenceNarrativeWorld::new("w:p");
    w.set_fact("t:lock", Value::Bool(true));
    let mut cfg = DomainConfig::new("d:p", "w:p", 1);
    cfg.observational_profile = true;
    let mut dom = OmenDomain::create_domain(cfg, good, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();

    // Parent hard constraint blocks t:child!
    let r1 = dom.process_epoch(&w, 10).unwrap();
    assert!(r1.deferred.iter().any(|(i, n, why)| i == &inst && n == "t:child" && why == "PARENT_LOCK"), "{:?}", r1.deferred);

    // Lift parent lock -> t:child runs, but observational_profile still denies world action requests!
    w.set_fact("t:lock", Value::Bool(false));
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert!(dom.outbox.is_empty(), "node policy cannot override observational profile denial");
    assert!(dom.journal.iter().any(|e| e.event_type == "policy.blocked"));
    dom.check_invariants().unwrap();
}

#[test]
fn milestone_blocks_with_MILESTONE_BLOCKED_at_its_evaluation_boundary_and_runs_fallback() {
    let pack = load::content_pack(&json::parse(r#"{
        "pack_id": "t:ms_bound",
        "graphs": {"t:g": {
            "nodes": [
                {"id": "t:goal", "kind": "narrative",
                 "eligibility": {"op": "fact_equals", "key": "t:ready", "value": true},
                 "outcomes": [{"id": "met", "when": {"op": "lit", "value": "true"}}]},
                {"id": "t:recovery", "kind": "narrative",
                 "eligibility": {"op": "gate_active", "gate_id": "t:ms_missed"},
                 "outcomes": [{"id": "recovered", "when": {"op": "lit", "value": "true"}}]}
            ],
            "outcome_groups": [{
                "id": "t:milestone",
                "min_count": 1,
                "max_count": 1,
                "members": [{"node": "t:goal", "outcome": "met"}],
                "deadline_ticks": 5,
                "fallback": {"set_gate": "t:ms_missed"}
            }],
            "completion_condition": {"op": "lit", "value": "false"}
        }}
    }"#).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w:mb");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:mb", "w:mb", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();

    // Before boundary (tick 4): t:goal can still resolve -> NOT blocked.
    w.advance_tick(4);
    dom.process_epoch(&w, 10).unwrap();
    assert!(dom.instances[&inst].blocked_milestones.is_empty());

    // At boundary (tick 5): milestone missed -> MILESTONE_BLOCKED recorded once, fallback gate activates, t:recovery runs!
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert!(dom.instances[&inst].blocked_milestones.contains("t:milestone"));
    assert!(dom.journal.iter().any(|e| e.event_type == "graph.milestone_blocked" && e.payload.get("code").and_then(Value::as_str) == Some("MILESTONE_BLOCKED")));
    assert!(dom.instances[&inst].active_gates.contains("t:ms_missed"));
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.node_id == "t:recovery" && o.status == OccurrenceStatus::Resolved));
    dom.check_invariants().unwrap();
}

#[test]
fn scripted_node_takes_authored_alternate_disposition_when_external_prerequisite_is_unsatisfied() {
    // Spec 13 (tw 548): "Scripted | Execute an explicitly authored order with configured gates and alternate outcomes."
    // "A scripted policy shall define an alternate disposition when an external prerequisite cannot be satisfied."
    let pack = load::content_pack(&json::parse(r#"{
        "pack_id": "t:scripted",
        "graphs": {"t:g": {
            "nodes": [
                {"id": "t:step1", "kind": "narrative", "policy": "scripted",
                 "alternate_disposition": {"outcome": "skipped"},
                 "outcomes": [
                     {"id": "done", "when": {"op": "lit", "value": "true"}},
                     {"id": "skipped", "when": {"op": "lit", "value": "false"}}
                 ]},
                {"id": "t:step2", "kind": "narrative", "policy": "scripted",
                 "eligibility": {"op": "fact_equals", "key": "t:prereq", "value": true},
                 "alternate_disposition": {"outcome": "bypassed"},
                 "outcomes": [
                     {"id": "achieved", "when": {"op": "lit", "value": "true"}},
                     {"id": "bypassed", "when": {"op": "lit", "value": "false"},
                      "effects": [{"type": "set_gate", "gate": "t:took_alt"}]}
                 ]},
                {"id": "t:step3", "kind": "narrative", "policy": "scripted",
                 "eligibility": {"op": "gate_active", "gate_id": "t:took_alt"},
                 "alternate_disposition": {"set_gate": "t:never_needed"},
                 "outcomes": [{"id": "finished", "when": {"op": "lit", "value": "true"}}]}
            ],
            "edges": [
                {"id": "t:e1", "kind": "requires", "source": "t:step1", "target": "t:step2", "source_outcome": "done"}
            ],
            "completion_condition": {"op": "outcome_is", "node": "t:step3", "outcome": "finished"}
        }}
    }"#).unwrap()).unwrap();
    assert!(OmenDomain::validate_content(&pack).valid, "{:?}", OmenDomain::validate_content(&pack).diagnostics);

    let mut w = ReferenceNarrativeWorld::new("w:sc");
    // External prerequisite t:prereq is FALSE!
    w.set_fact("t:prereq", Value::Bool(false));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:sc", "w:sc", 1), pack.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 16).unwrap();

    // step1 resolved "done" -> step2's requires edge met, external prerequisite false -> step2 took authored alternate "bypassed"
    // -> opened gate t:took_alt -> step3 ran "finished" -> graph Resolved!
    let s2 = dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:step2").expect("step2 occurrence");
    assert_eq!((s2.status, s2.outcome_id.as_deref()), (OccurrenceStatus::Resolved, Some("bypassed")));
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Resolved);
    assert!(dom.journal.iter().any(|e| e.event_type == "node.resolved" && e.node_id.as_deref() == Some("t:step2") && e.payload.get("alternate_disposition") == Some(&Value::Bool(true))));
    dom.check_invariants().unwrap();

    // When external prerequisite IS true, step2 takes its normal outcome "achieved" (NOT the alternate)!
    w.set_fact("t:prereq", Value::Bool(true));
    let mut dom2 = OmenDomain::create_domain(DomainConfig::new("d:sc2", "w:sc", 1), pack, &w.capabilities()).unwrap();
    let inst2 = dom2.instantiate_graph("t:g", BTreeMap::new(), "cmd:2").unwrap();
    dom2.process_epoch(&w, 16).unwrap();
    let s2_ok = dom2.instances[&inst2].occurrences.values().find(|o| o.node_id == "t:step2").expect("step2 occurrence");
    assert_eq!((s2_ok.status, s2_ok.outcome_id.as_deref()), (OccurrenceStatus::Resolved, Some("achieved")));
    dom2.check_invariants().unwrap();
}
