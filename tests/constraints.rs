//! Spec 14 (tw 540): Constraint scopes (node, arc, instance, domain), evaluation phases (candidate, selection,
//! request, outcome, completion), expiry, severities (hard, soft, informational), conflict trace, graph fallback,
//! and static contradiction detection between hard constraints.

use nexus::{json, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, InstanceStatus, OccurrenceStatus, OmenDomain};
use std::collections::BTreeMap;

#[test]
fn constraints_enforce_all_scopes_phases_expiry_informational_diagnostics_and_conflict_traces() {
    let pack = load::content_pack(&json::parse(r#"{
        "pack_id": "t:constraints",
        "graphs": {
            "t:g": {
                "arcs": ["a:one", "a:two"],
                "constraint_fallback": {"set_gate": "t:fallback_gate"},
                "nodes": [
                    {"id": "t:n_arc1", "arc_id": "a:one", "kind": "narrative", "priority": 30,
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:n_arc2", "arc_id": "a:two", "kind": "narrative", "priority": 25,
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:n_sel", "arc_id": "a:two", "kind": "narrative", "priority": 20,
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:n_req", "arc_id": "a:two", "kind": "world_action", "priority": 15,
                     "start_effects": [{"type": "request_world_action", "action": "t:do_world"}],
                     "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]},
                    {"id": "t:n_out", "arc_id": "a:two", "kind": "narrative", "priority": 10,
                     "outcomes": [
                         {"id": "forbidden_out", "order": 1, "when": {"op": "fact_equals", "key": "t:want_out", "value": true}},
                         {"id": "allowed_out", "order": 2, "when": {"op": "lit", "value": "true"}}
                     ]}
                ],
                "constraints": [
                    {"id": "t:c_arc_exp", "scope": "arc", "target_arc": "a:one", "evaluation_phase": "candidate",
                     "severity": "hard", "expiry": 3, "reason_code": "ARC_LOCK",
                     "condition": {"op": "lit", "value": "true"}},
                    {"id": "t:c_sel", "scope": "node", "target_node": "t:n_sel", "evaluation_phase": "selection",
                     "severity": "hard", "reason_code": "SEL_BLOCKED",
                     "condition": {"op": "fact_equals", "key": "t:block_sel", "value": true}},
                    {"id": "t:c_req", "scope": "node", "target_node": "t:n_req", "evaluation_phase": "request",
                     "severity": "hard", "reason_code": "REQ_BLOCKED",
                     "condition": {"op": "fact_equals", "key": "t:block_req", "value": true}},
                    {"id": "t:c_out", "scope": "node", "target_node": "t:n_out", "evaluation_phase": "outcome",
                     "severity": "hard", "reason_code": "OUT_BLOCKED",
                     "condition": {"op": "fact_equals", "key": "t:block_out", "value": true}},
                    {"id": "t:c_comp", "scope": "instance", "evaluation_phase": "completion",
                     "severity": "hard", "reason_code": "COMP_BLOCKED",
                     "condition": {"op": "fact_equals", "key": "t:block_comp", "value": true}},
                    {"id": "t:c_info", "scope": "node", "target_node": "t:n_arc2", "evaluation_phase": "candidate",
                     "severity": "informational", "reason_code": "INFO_NOTE",
                     "condition": {"op": "lit", "value": "true"}}
                ],
                "completion_condition": {"op": "outcome_is", "node": "t:n_arc1", "outcome": "ok"}
            },
            "t:other": {
                "nodes": [
                    {"id": "t:other_node", "kind": "narrative",
                     "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
                ],
                "constraints": [
                    {"id": "t:c_domain", "scope": "domain", "evaluation_phase": "candidate",
                     "severity": "hard", "reason_code": "DOMAIN_FREEZE",
                     "condition": {"op": "fact_equals", "key": "t:freeze_all", "value": true}}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            }
        }
    }"#).unwrap()).unwrap();

    let mut w = ReferenceNarrativeWorld::new("w:c");
    w.set_fact("t:block_sel", Value::Bool(true));
    w.set_fact("t:block_req", Value::Bool(true));
    w.set_fact("t:block_out", Value::Bool(true));
    w.set_fact("t:block_comp", Value::Bool(true));
    w.set_fact("t:want_out", Value::Bool(true));
    w.set_fact("t:freeze_all", Value::Bool(false));

    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:c", "w:c", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();

    // Tick 1:
    // - t:n_arc1 blocked by arc-scoped hard constraint t:c_arc_exp (expires at tick 3)
    // - t:n_arc2 IS selected and informational constraint t:c_info writes constraint.diagnostic without blocking!
    // - t:n_sel blocked at selection phase with SEL_BLOCKED
    // - t:n_req blocked at request phase with REQ_BLOCKED and NO outbox request created
    // - t:n_out runs, but outcome phase hard constraint blocks committing an outcome!
    w.advance_tick(1);
    let r1 = dom.process_epoch(&w, 16).unwrap();
    assert!(r1.deferred.iter().any(|(_, n, why)| n == "t:n_arc1" && why == "ARC_LOCK"), "{:?}", r1.deferred);
    assert!(r1.deferred.iter().any(|(_, n, why)| n == "t:n_sel" && why == "SEL_BLOCKED"), "{:?}", r1.deferred);
    assert!(r1.deferred.iter().any(|(_, n, why)| n == "t:n_req" && why == "REQ_BLOCKED"), "{:?}", r1.deferred);
    assert!(dom.outbox.is_empty(), "request-phase hard constraint must create zero outbox requests");
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.node_id == "t:n_arc2" && o.status == OccurrenceStatus::Resolved));
    assert!(
        dom.journal.iter().any(|e| e.event_type == "constraint.diagnostic" && e.payload.get("constraint_id").and_then(Value::as_str) == Some("t:c_info")),
        "informational constraint must emit diagnostic without blocking"
    );
    let out_occ = dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:n_out").unwrap();
    assert_eq!(out_occ.status, OccurrenceStatus::Suspended, "outcome-phase hard constraint refuses outcome commitment");
    assert_eq!(out_occ.outcome_id, None);

    // Tick 3: t:c_arc_exp expires! t:n_arc1 resolves, satisfying completion_condition,
    // BUT t:c_comp (completion phase hard constraint) still keeps instance Running!
    w.advance_tick(2);
    dom.process_epoch(&w, 16).unwrap();
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.node_id == "t:n_arc1" && o.status == OccurrenceStatus::Resolved));
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Running, "completion-phase constraint blocks graph resolution");

    // Lift t:block_sel, t:block_req, t:block_comp -> t:n_sel runs, t:n_req creates request, graph resolves!
    w.set_fact("t:block_sel", Value::Bool(false));
    w.set_fact("t:block_req", Value::Bool(false));
    w.set_fact("t:block_comp", Value::Bool(false));
    w.advance_tick(1);
    dom.process_epoch(&w, 16).unwrap();
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.node_id == "t:n_sel" && o.status == OccurrenceStatus::Resolved));
    assert_eq!(dom.outbox.len(), 1, "t:n_req now enqueues its request once request constraint clears");
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Resolved, "graph resolves once completion constraint clears");

    // Domain-scoped hard constraint declared on t:other blocks a fresh instance of t:g across graphs!
    let inst2 = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:2").unwrap();
    w.set_fact("t:freeze_all", Value::Bool(true));
    w.advance_tick(1);
    let r_dom = dom.process_epoch(&w, 16).unwrap();
    assert!(
        r_dom.deferred.iter().any(|(i, n, why)| i == &inst2 && n == "t:n_arc2" && why == "DOMAIN_FREEZE"),
        "domain-scoped constraint must apply across all live instances: {:?}",
        r_dom.deferred
    );
    dom.check_invariants().unwrap();
}

#[test]
fn conflicting_hard_constraints_are_diagnosed_at_validation_and_emit_conflict_trace_and_fallback_at_runtime() {
    // 1. Static validator detects contradictory hard constraints (P and Not(P)) naming both IDs!
    let contra = load::content_pack(&json::parse(r#"{
        "pack_id": "t:contra",
        "graphs": {"t:g": {
            "nodes": [{"id": "t:n", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}],
            "constraints": [
                {"id": "t:c1", "target_node": "t:n", "hard": true, "reason_code": "R1",
                 "condition": {"op": "fact_equals", "key": "t:flag", "value": true}},
                {"id": "t:c2", "target_node": "t:n", "hard": true, "reason_code": "R2",
                 "condition": {"op": "not", "arg": {"op": "fact_equals", "key": "t:flag", "value": true}}}
            ]
        }}
    }"#).unwrap()).unwrap();
    let rep = OmenDomain::validate_content(&contra);
    assert!(!rep.valid, "contradictory hard constraints must fail validation");
    let diag = rep.diagnostics.iter().find(|d| d.code == "CONSTRAINT_CONFLICT").expect("CONSTRAINT_CONFLICT diagnostic");
    assert!(diag.message.contains("t:c1") && diag.message.contains("t:c2"), "must name both conflicting constraints: {}", diag.message);

    // 2. Runtime conflict: two hard constraints simultaneously block an operation -> constraint.conflict journal
    //    trace names BOTH constraints and applies the graph's constraint_fallback (set_gate)!
    let runtime_pack = load::content_pack(&json::parse(r#"{
        "pack_id": "t:rt_conf",
        "graphs": {"t:g": {
            "constraint_fallback": {"set_gate": "t:conflict_fallback"},
            "nodes": [
                {"id": "t:target", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                {"id": "t:fallback_node", "eligibility": {"op": "gate_active", "gate_id": "t:conflict_fallback"},
                 "outcomes": [{"id": "recovered", "when": {"op": "lit", "value": "true"}}]}
            ],
            "constraints": [
                {"id": "t:c_a", "target_node": "t:target", "hard": true, "reason_code": "CA",
                 "condition": {"op": "fact_equals", "key": "t:a", "value": true}},
                {"id": "t:c_b", "target_node": "t:target", "hard": true, "reason_code": "CB",
                 "condition": {"op": "fact_equals", "key": "t:b", "value": true}}
            ],
            "completion_condition": {"op": "outcome_is", "node": "t:fallback_node", "outcome": "recovered"}
        }}
    }"#).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w:cf");
    w.set_fact("t:a", Value::Bool(true));
    w.set_fact("t:b", Value::Bool(true));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:cf", "w:cf", 1), runtime_pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 16).unwrap();

    let conf = dom.journal.iter().find(|e| e.event_type == "constraint.conflict").expect("constraint.conflict trace");
    let ids: Vec<&str> = conf.payload.get("constraints").and_then(Value::as_list).unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(ids, vec!["t:c_a", "t:c_b"], "conflict trace must identify both conflicting constraints");
    assert!(dom.instances[&inst].active_gates.contains("t:conflict_fallback"), "configured graph fallback must fire");
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Resolved, "authored fallback node recovered the graph");
    dom.check_invariants().unwrap();
}
