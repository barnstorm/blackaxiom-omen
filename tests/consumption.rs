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

/// OM-03.T3, the bound on history (spec 9.3: "For a historical event trigger, store the event ID and consumption
/// scope"; 28: "Bound memory use with paged journal storage and indexes"). An instance keeps one record for events its
/// conditions cannot tell apart (the same type, actor, subjects and the payload fields a condition reads) and a
/// record for each event a consuming condition may still take, since each such event authorizes a selection of its
/// own. What the conditions decide is the same as with every event kept: the same selections, on both routing paths.
#[test]
fn an_instance_keeps_one_record_for_events_its_conditions_cannot_tell_apart_and_one_for_each_it_may_consume() {
    let json = r#"{"pack_id": "t:pack", "graphs": {"t:g": {
        "roles": [{"id": "t:who", "entity_type": "thing", "mode": "context", "context_key": "subject"}],
        "nodes": [
            {"id": "t:ready", "eligibility": {"op": "event_matched", "event_type": "t:signal", "scope": "instance", "payload_equals": {"phase": "ready"}},
             "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:count", "repeat": {"max_count": 50}, "eligibility": {"op": "event_matched", "event_type": "t:tally", "scope": "instance", "consume": "t:tallied"},
             "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
        ],
        "completion_condition": {"op": "lit", "value": "false"}
    }}}"#;
    let mut hashes = Vec::new();
    for indexed in [true, false] {
        let pack = load::content_pack(&nexus::json::parse(json).unwrap()).unwrap();
        let mut w = ReferenceNarrativeWorld::new("w");
        w.add_entity("ent:1", "thing", true);
        let mut cfg = DomainConfig::new("d", "w", 1);
        cfg.indexed_routing = indexed;
        let mut dom = OmenDomain::create_domain(cfg, pack, &w.capabilities()).unwrap();
        let inst = dom.instantiate_graph("t:g", BTreeMap::from([("subject".to_string(), Value::from("ent:1"))]), "cmd:1").unwrap();
        let records = |dom: &OmenDomain, t: &str| dom.instances[&inst].matched_events.iter().filter(|m| m.event_type == t).count();
        // Forty signals about the subject, each with a sequence number no condition reads, all pending: one record.
        for seq in 0..40 {
            w.emit_event_with("t:signal", None, vec!["ent:1".into()], Value::map([("phase", "pending".into()), ("seq", Value::Int(seq))]));
        }
        dom.process_epoch(&w, 10).unwrap();
        assert_eq!(records(&dom, "t:signal"), 1, "forty events the conditions cannot tell apart");
        assert_eq!(count(&dom, &inst, "t:ready"), 0);
        // A signal in the phase a condition reads is told apart, kept, and selects the node.
        w.advance_tick(1);
        w.emit_event_with("t:signal", None, vec!["ent:1".into()], Value::map([("phase", "ready".into()), ("seq", Value::Int(40))]));
        w.emit_event_with("t:signal", None, vec!["ent:1".into()], Value::map([("phase", "ready".into()), ("seq", Value::Int(41))]));
        dom.process_epoch(&w, 10).unwrap();
        assert_eq!(records(&dom, "t:signal"), 2);
        assert_eq!(count(&dom, &inst, "t:ready"), 1);
        // Five tallies, each one a consuming condition may take: five records, and each is taken once.
        w.advance_tick(1);
        for _ in 0..5 {
            w.emit_event_with("t:tally", None, vec!["ent:1".into()], Value::map([]));
        }
        dom.process_epoch(&w, 10).unwrap();
        assert_eq!(records(&dom, "t:tally"), 5);
        for _ in 0..6 {
            w.advance_tick(1);
            dom.process_epoch(&w, 10).unwrap();
        }
        assert_eq!(count(&dom, &inst, "t:count"), 5, "one selection for each tally, however many epochs");
        assert_eq!(dom.instances[&inst].consumed_events["t:tallied"].len(), 5);
        hashes.push(dom.state_hash());
    }
    assert_eq!(hashes[0], hashes[1], "the index and the full scan keep the same records");
}
