//! A historical event trigger is processed once per consumption scope (spec 9.3: "For a historical event trigger,
//! store the event ID and consumption scope."; AT-07).

use nexus::Value;
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, OmenDomain};
use std::collections::BTreeMap;

/// A repeatable node woken by a report, at most once a tick. With `consume` each report is answered once; without it
/// the report, once seen, keeps the node eligible until its repeat limit.
fn pack(consume: &str) -> String {
    format!(
        r#"{{"pack_id": "t:pack", "graphs": {{"t:g": {{
        "nodes": [
            {{"id": "t:answer", "repeat": {{"max_count": 5, "cooldown_ticks": 1}},
              "eligibility": {{"op": "event_matched", "event_type": "t:report" {consume}}},
              "outcomes": [{{"id": "answered", "when": {{"op": "lit", "value": "true"}}}}]}},
            {{"id": "t:file", "repeat": {{"max_count": 5}},
              "eligibility": {{"op": "event_matched", "event_type": "t:report", "consume": "t:filing"}},
              "outcomes": [{{"id": "filed", "when": {{"op": "lit", "value": "true"}}}}]}}
        ],
        "completion_condition": {{"op": "lit", "value": "false"}}
    }}}}}}"#
    )
}

fn count(dom: &OmenDomain, inst: &str, node: &str) -> usize {
    dom.instances[inst].occurrences.values().filter(|o| o.node_id == node).count()
}

fn run(consume: &str) -> (OmenDomain, ReferenceNarrativeWorld, String) {
    let pack = load::content_pack(&nexus::json::parse(&pack(consume)).unwrap()).unwrap();
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    (dom, w, inst)
}

#[test]
fn at07_a_matched_event_is_processed_once_per_consumption_scope() {
    let (mut dom, mut w, inst) = run(r#", "consume": "t:answering""#);
    w.emit_event("t:report", Value::map([]));
    for _ in 0..3 {
        dom.process_epoch(&w, 10).unwrap();
        w.advance_tick(1);
    }
    // One report, one answer, however many epochs see it; and the same report is filed once in its own scope.
    assert_eq!(count(&dom, &inst, "t:answer"), 1);
    assert_eq!(count(&dom, &inst, "t:file"), 1);
    // The event id is stored under each scope, and the selection names it as its cause.
    let report = w.events_since(0)[0].event_id.clone();
    let consumed = &dom.instances[&inst].consumed_events;
    assert_eq!(consumed.get("t:answering").map(|s| s.iter().cloned().collect::<Vec<_>>()), Some(vec![report.clone()]));
    assert_eq!(consumed.get("t:filing").map(|s| s.iter().cloned().collect::<Vec<_>>()), Some(vec![report.clone()]));
    let selected: Vec<&omen::NarrativeEvent> = dom.journal.iter().filter(|e| e.event_type == "node.selected").collect();
    assert!(selected.iter().all(|e| e.cause_event_refs == vec![report.clone()]), "{selected:?}");

    // Two more reports, two more answers, each once.
    w.emit_event("t:report", Value::map([]));
    w.emit_event("t:report", Value::map([]));
    for _ in 0..3 {
        dom.process_epoch(&w, 10).unwrap();
        w.advance_tick(1);
    }
    assert_eq!(count(&dom, &inst, "t:answer"), 3);
    assert_eq!(count(&dom, &inst, "t:file"), 3);

    // The consumed ids survive a checkpoint: the restored domain does not answer them again.
    let cp = dom.export_checkpoint();
    let mut restored = dom.counterfactual_branch();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.instances[&inst].consumed_events, dom.instances[&inst].consumed_events);
    restored.process_epoch(&w, 10).unwrap();
    assert_eq!(count(&restored, &inst, "t:answer"), 3);
}

#[test]
fn without_a_consumption_scope_a_seen_event_keeps_its_node_eligible() {
    let (mut dom, mut w, inst) = run("");
    w.emit_event("t:report", Value::map([]));
    for _ in 0..3 {
        dom.process_epoch(&w, 10).unwrap();
        w.advance_tick(1);
    }
    // The node reads the current state, a report having been seen, so it recurs at each later tick.
    assert_eq!(count(&dom, &inst, "t:answer"), 3);
    assert_eq!(count(&dom, &inst, "t:file"), 1);
}

#[test]
fn a_consumption_scope_is_named_by_a_string() {
    let err = load::content_pack(&nexus::json::parse(&pack(r#", "consume": true"#)).unwrap()).unwrap_err();
    assert_eq!(err.code, nexus::ErrorCode::InvalidSchema, "{}", err.message);
}
