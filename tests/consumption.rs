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
/// conditions cannot tell apart (the same type, actor, subjects and the payload fields a condition reads). An event a
/// consuming condition may still take authorizes a selection of its own: each is taken once, and a record is kept of
/// each one taken. What the conditions decide is the same as with every event kept: the same selections, on both
/// routing paths.
#[test]
fn an_instance_keeps_one_record_for_events_its_conditions_cannot_tell_apart_and_takes_each_a_consuming_condition_may_take_once() {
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
        // Five tallies, each one a consuming condition may take: each is taken once, and its record kept.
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

/// A tally a consuming condition takes, behind a hard constraint while the world fact `t:closed` is true.
const HELD_BACK: &str = r#"{"pack_id": "t:pack", "graphs": {"t:g": {
    "roles": [{"id": "t:who", "entity_type": "thing", "mode": "context", "context_key": "subject"}],
    "nodes": [
        {"id": "t:count", "repeat": {"max_count": 1000}, "eligibility": {"op": "event_matched", "event_type": "t:tally", "scope": "instance", "consume": "t:tallied"},
         "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
    ],
    "constraints": [{"id": "t:shut", "target_node": "t:count", "hard": true, "condition": {"op": "fact_equals", "key": "t:closed", "value": true}, "reason_code": "T_SHUT"}],
    "completion_condition": {"op": "lit", "value": "false"}
}}}"#;

fn held_back(indexed: bool) -> (OmenDomain, ReferenceNarrativeWorld, String) {
    let pack = load::content_pack(&nexus::json::parse(HELD_BACK).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    w.add_entity("ent:1", "thing", true);
    w.set_fact("t:closed", Value::Bool(true));
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.indexed_routing = indexed;
    let mut dom = OmenDomain::create_domain(cfg, pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::from([("subject".to_string(), Value::from("ent:1"))]), "cmd:1").unwrap();
    (dom, w, inst)
}

/// The ids of the world events the selections consumed, in the order of the selections.
fn consumed_in_order(dom: &OmenDomain) -> Vec<String> {
    dom.journal.iter().filter(|e| e.event_type == "node.selected").flat_map(|e| e.cause_event_refs.clone()).collect()
}

fn state_len(dom: &OmenDomain) -> usize {
    nexus::json::encode(&dom.canonical_state()).len()
}

/// OM-03.T3, memory for a consuming condition (spec 28: "Bound memory use with paged journal storage and indexes";
/// 9.3: "For a historical event trigger, store the event ID and consumption scope"; AT-07: "Matched event is
/// processed once per consumption scope"). Tallies a consuming condition could take, while a hard constraint keeps its
/// node from ever being selected, leave one record and a count: the instance's state does not grow with them, on
/// both routing paths. The tallies are not lost: they stay in the world's journal, and when the constraint lifts each
/// is taken once, in the order the world committed them, with its own id as the selection's cause, as if every one had
/// been kept. A checkpoint in the middle restores to the same.
#[test]
fn a_consuming_condition_never_selected_keeps_one_record_and_a_count_and_each_tally_is_taken_once_in_order_later() {
    let mut finals = Vec::new();
    for indexed in [true, false] {
        let (mut dom, mut w, inst) = held_back(indexed);
        let tally = |w: &mut ReferenceNarrativeWorld, n: usize| {
            for _ in 0..n {
                w.emit_event_with("t:tally", None, vec!["ent:1".into()], Value::map([]));
            }
        };
        tally(&mut w, 10);
        dom.process_epoch(&w, 10).unwrap();
        let at_10 = state_len(&dom);
        for _ in 0..9 {
            w.advance_tick(1);
            tally(&mut w, 10);
            dom.process_epoch(&w, 10).unwrap();
        }
        assert_eq!(count(&dom, &inst, "t:count"), 0, "the hard constraint holds the node back");
        let records = dom.instances[&inst].matched_events.iter().filter(|m| m.event_type == "t:tally").count();
        assert_eq!(records, 1, "one record of the hundred tallies the instance is waiting to take");
        let runs = &dom.instances[&inst].paged_events;
        assert_eq!(runs.len(), 1);
        let run = runs.values().next().unwrap();
        assert_eq!((run.count, run.last_sequence), (99, 100), "the other ninety-nine are counted, in the world's journal up to sequence 100");
        assert_eq!(run.next.sequence, 2, "the first of them is known by its sequence");
        assert!(state_len(&dom) <= at_10 + 16, "the state at a hundred tallies, {} bytes, is the state at ten, {at_10} bytes, but for the count", state_len(&dom));

        // The constraint lifts: every tally is taken once, in the world's order, each the cause of its own selection.
        w.set_fact("t:closed", Value::Bool(false));
        let all: Vec<String> = w.events.iter().filter(|e| e.event_type == "t:tally").map(|e| e.event_id.clone()).collect();
        assert_eq!(all.len(), 100);
        let mut saved = None;
        for round in 0..200 {
            w.advance_tick(1);
            dom.process_epoch(&w, 10).unwrap();
            if round == 2 {
                saved = Some(dom.export_checkpoint());
            }
        }
        assert_eq!(count(&dom, &inst, "t:count"), 100);
        assert_eq!(consumed_in_order(&dom), all, "each tally once, in the order the world committed them");
        assert_eq!(dom.instances[&inst].consumed_events["t:tallied"].len(), 100);
        assert!(dom.instances[&inst].paged_events.is_empty(), "nothing is left to take");

        // A domain restored from the checkpoint taken part way takes the rest as the uninterrupted one did.
        let mut restored = dom.counterfactual_branch();
        restored.restore_checkpoint(&saved.unwrap()).unwrap();
        let taken = count(&restored, &inst, "t:count");
        assert!(taken > 0 && taken < 100, "{taken} taken at the save");
        assert_eq!(restored.instances[&inst].paged_events.values().next().unwrap().count as usize, 100 - taken, "the run's count is in the checkpoint: the first tally was the record, the rest came from the run");
        for _ in 0..200 {
            restored.process_epoch(&w, 10).unwrap();
            w.advance_tick(1);
        }
        assert_eq!(consumed_in_order(&restored), all);
        assert_eq!(restored.instances[&inst].consumed_events, dom.instances[&inst].consumed_events);
        finals.push(dom.state_hash());
    }
    assert_eq!(finals[0], finals[1], "the index and the full scan keep the same records and counts");
}

/// The tallies left in the world's journal are read back from it (spec 28: "paged journal storage"). A world that no
/// longer holds them cannot give the next one: the selection that would take it is not made and the epoch reports a
/// history gap, with the node still eligible (spec 20: "A gap in the event stream shall stop progression until the
/// adapter restores the missing inputs or a compatible checkpoint"). When the world has them again, the rest are taken.
#[test]
fn a_tally_the_world_no_longer_holds_stops_the_selection_that_would_take_it_until_the_world_has_it_again() {
    let (mut dom, mut w, inst) = held_back(true);
    for _ in 0..3 {
        w.emit_event_with("t:tally", None, vec!["ent:1".into()], Value::map([]));
    }
    dom.process_epoch(&w, 10).unwrap();
    let journal = std::mem::take(&mut w.events);
    w.set_fact("t:closed", Value::Bool(false));
    // The first tally is a record and the second the run's next: both are taken without the world. Taking the
    // second asks the world for the third, which it no longer holds.
    let mut gap = false;
    for _ in 0..6 {
        w.advance_tick(1);
        let r = dom.process_epoch(&w, 10).unwrap();
        gap |= r.history_gap;
    }
    assert!(gap, "the epoch reports the gap");
    assert_eq!(count(&dom, &inst, "t:count"), 1, "the first tally is taken; the second waits for the world to give the third");
    assert_eq!(dom.instances[&inst].paged_events.values().next().unwrap().count, 2);
    let ids: Vec<String> = journal.iter().map(|e| e.event_id.clone()).collect();
    assert_eq!(consumed_in_order(&dom), ids[..1].to_vec());

    w.events = journal;
    for _ in 0..6 {
        w.advance_tick(1);
        assert!(!dom.process_epoch(&w, 10).unwrap().history_gap);
    }
    assert_eq!(consumed_in_order(&dom), ids);
}
