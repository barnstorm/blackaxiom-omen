//! Spec 12 and 17: the lifecycle states a development and an obligation can hold, reached through the run time and
//! asserted: an obligation invalidated by authority, by an effect and by a resolves edge (17: "Obligation states:
//! open, suspended, fulfilled, broken, waived, invalidated"); an occurrence in "suspended" becoming invalidated by its
//! rule, expired at its deadline, or cancelled by authority (12: "Suspended | Active, invalidated, expired,
//! cancelled, failed"), each with its request's disposition, and each kept by a save and restore. OM-R04.T4: "Every
//! normative edge, lifecycle and outcome is exercised by an actual assertion."
//! Before: no test asserted an obligation's "invalidated", nor a suspended occurrence's invalidation, expiry or
//! cancellation.

use nexus::{json, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, ContentPack, DomainConfig, InstanceStatus, JournalEventType, ObligationStatus, OccurrenceStatus, OmenDomain, RequestStatus};
use std::collections::BTreeMap;

fn pack() -> ContentPack {
    let text = r#"{"pack_id": "t:pack", "graphs": {"t:g": {
      "nodes": [
        {"id": "t:open", "eligibility": {"op": "fact_equals", "key": "go:open", "value": true}, "priority": 60,
         "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "order": 1, "effects": []}]},
        {"id": "t:void", "eligibility": {"op": "fact_equals", "key": "go:void", "value": true}, "priority": 50,
         "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "order": 1,
                       "effects": [{"type": "dispose_obligation", "obligation": "t:debt", "disposition": "void", "status": "invalidated"}]}]},
        {"id": "t:waive", "eligibility": {"op": "fact_equals", "key": "go:waive", "value": true}, "priority": 50,
         "outcomes": [{"id": "waived", "when": {"op": "lit", "value": "true"}, "order": 1, "effects": []}]},
        {"id": "t:settle", "eligibility": {"op": "obligation_is", "obligation": "t:debt", "status": "invalidated"}, "priority": 40,
         "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}, "order": 1, "effects": []}]},
        {"id": "t:work", "kind": "world_action", "eligibility": {"op": "fact_equals", "key": "go:work", "value": true}, "priority": 30,
         "start_effects": [{"type": "request_world_action", "action": "t:act"}], "timeout_ticks": 3,
         "invalidation": {"when": {"op": "fact_equals", "key": "t:void", "value": true}, "states": ["active", "suspended"]},
         "outcomes": [{"id": "done", "when": {"op": "request_result_is", "value": "completed"}, "order": 1},
                      {"id": "failed", "when": {"op": "request_result_is", "value": "failed"}, "order": 2}]},
        {"id": "t:pause", "eligibility": {"op": "fact_equals", "key": "go:pause", "value": true}, "priority": 20,
         "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "order": 1, "effects": []}]}
      ],
      "edges": [
        {"id": "t:e_void", "kind": "resolves", "source": "t:waive", "target": "t:settle", "source_outcome": "waived", "token": "t:debt", "status": "invalidated"},
        {"id": "t:e_hold", "kind": "suspends", "source": "t:pause", "target": "t:work", "source_outcome": "done", "token": "t:hold"}
      ],
      "obligations": [{"id": "t:debt", "open_on": "t:open", "permitted_dispositions": ["void", "waived"], "deadline_ticks": 5,
                       "escalation": [{"id": "t:esc", "after_ticks": 3, "urgency_delta": 1, "target_node": "t:work"}], "closure_required": true}]
    }}}"#;
    let p = load::content_pack(&json::parse(text).unwrap()).expect("the graph loads");
    let report = OmenDomain::validate_content(&p);
    assert!(report.valid, "{:?}", report.diagnostics);
    p
}

struct Rig {
    w: ReferenceNarrativeWorld,
    dom: OmenDomain,
    inst: String,
}

impl Rig {
    fn new() -> Self {
        let w = ReferenceNarrativeWorld::new("w");
        let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(), &w.capabilities()).unwrap();
        let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
        Rig { w, dom, inst }
    }

    fn tick(&mut self, facts: &[(&str, Value)]) -> omen::EpochResult {
        for (k, v) in facts {
            self.w.set_fact(k, v.clone());
        }
        self.w.advance_tick(1);
        let r = self.dom.process_epoch(&self.w, 10).unwrap();
        self.dom.check_invariants().unwrap();
        r
    }

    fn input(&mut self, cmd: &str, kind: &str, payload: Value) -> nexus::Result<nexus::Receipt> {
        let r = self.dom.submit_input(cmd, kind, None, payload);
        if r.is_ok() {
            self.dom.check_invariants().unwrap();
        }
        r
    }

    fn occ(&self, node: &str) -> omen::Occurrence {
        self.dom.instances[&self.inst].occurrences.values().find(|o| o.node_id == node).unwrap().clone()
    }

    fn debt(&self) -> omen::ObligationRecord {
        self.dom.instances[&self.inst].obligations.values().find(|o| o.definition_id == "t:debt").unwrap().clone()
    }

    fn events(&self, kind: &str) -> Vec<omen::NarrativeEvent> {
        self.dom.journal.iter().filter(|e| e.event_type == kind).cloned().collect()
    }

    /// The story with the debt opened.
    fn opened() -> Self {
        let mut rig = Rig::new();
        rig.tick(&[("go:open", true.into())]);
        assert_eq!(rig.debt().status, ObligationStatus::Open);
        rig
    }

    /// The story with the work in flight and then suspended by the suspends edge.
    fn suspended() -> Self {
        let mut rig = Rig::new();
        // The debt opens too: while it is open the story goes on.
        rig.tick(&[("go:open", true.into()), ("go:work", true.into())]);
        assert_eq!(rig.occ("t:work").status, OccurrenceStatus::Active);
        assert_eq!(rig.occ("t:work").deadline_tick, Some(4));
        rig.tick(&[("go:pause", true.into())]);
        let work = rig.occ("t:work");
        assert_eq!((work.status, work.suspension_tokens.iter().cloned().collect::<Vec<_>>()), (OccurrenceStatus::Suspended, vec!["t:hold".to_string()]));
        rig
    }

    fn restored(&self) -> OmenDomain {
        let mut back = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(), &self.w.capabilities()).unwrap();
        back.restore_checkpoint(&self.dom.export_checkpoint()).unwrap();
        assert_eq!(back.state_hash(), self.dom.state_hash());
        back.check_invariants().unwrap();
        back
    }
}

#[test]
fn an_obligation_is_invalidated_by_authority_by_an_effect_and_by_a_resolves_edge_and_the_graph_completes() {
    // By authority (spec 22.1: "administrative obligation disposition").
    let mut rig = Rig::opened();
    let before = rig.dom.state_hash();
    let bad = rig.input("cmd:x", "core:dispose_obligation", Value::map([("instance_id", rig.inst.as_str().into()), ("obligation_def_id", "t:debt".into()), ("disposition", "nope".into()), ("status", "invalidated".into())]));
    let bad = match bad {
        Ok(_) => panic!("a disposition the obligation does not permit was accepted"),
        Err(e) => e,
    };
    assert_eq!(bad.code, nexus::ErrorCode::PreconditionFailed, "{bad}");
    assert!(bad.message.contains("does not permit the disposition"), "{bad}");
    assert_eq!(rig.dom.state_hash(), before);
    rig.input("cmd:void", "core:dispose_obligation", Value::map([("instance_id", rig.inst.as_str().into()), ("obligation_def_id", "t:debt".into()), ("disposition", "void".into()), ("status", "invalidated".into())])).unwrap();
    let debt = rig.debt();
    assert_eq!((debt.status, debt.disposition.as_deref()), (ObligationStatus::Invalidated, Some("void")));
    let disposed = rig.events("obligation.disposed");
    assert_eq!(disposed.len(), 1);
    assert_eq!(disposed[0].payload, Value::map([("obligation_id", debt.obligation_id.as_str().into()), ("disposition", "void".into())]));
    assert_eq!(rig.dom.instances[&rig.inst].status, InstanceStatus::Running, "until the epoch looks");
    rig.tick(&[]);
    assert_eq!(rig.occ("t:settle").outcome_id.as_deref(), Some("ok"), "a node can wait on the state");
    assert_eq!(rig.dom.instances[&rig.inst].status, InstanceStatus::Resolved, "an invalidated required obligation no longer blocks completion");
    let back = rig.restored();
    assert_eq!(back.instances[&rig.inst].obligations[&debt.obligation_id].status, ObligationStatus::Invalidated);
    assert_eq!(back.instances[&rig.inst].status, InstanceStatus::Resolved);

    // By an effect of a node's outcome.
    let mut rig = Rig::new();
    rig.tick(&[("go:open", true.into()), ("go:void", true.into())]);
    let debt = rig.debt();
    assert_eq!((debt.status, debt.disposition.as_deref()), (ObligationStatus::Invalidated, Some("void")));
    rig.tick(&[]);
    assert_eq!(rig.dom.instances[&rig.inst].status, InstanceStatus::Resolved);
    assert_eq!(rig.events("obligation.disposed").len(), 1);

    // By a resolves edge whose disposition maps to the state.
    let mut rig = Rig::opened();
    rig.tick(&[("go:waive", true.into())]);
    let debt = rig.debt();
    assert_eq!((debt.status, debt.disposition.as_deref()), (ObligationStatus::Invalidated, Some("waived")));
    let processed = rig.events("edge.processed");
    assert_eq!(processed.len(), 1);
    assert_eq!(processed[0].payload.get("edge_id").and_then(Value::as_str), Some("t:e_void"));
    let disposed = rig.events("obligation.disposed");
    assert_eq!(disposed[0].cause_event_refs, vec![processed[0].event_id.clone()], "the disposition's cause is the edge's record");
    rig.tick(&[]);
    assert_eq!(rig.dom.instances[&rig.inst].status, InstanceStatus::Resolved);
    rig.restored();
}

#[test]
fn a_suspended_occurrence_expires_at_its_deadline_and_a_result_that_comes_later_is_a_late_result() {
    let mut rig = Rig::suspended();
    let work = rig.occ("t:work");
    rig.tick(&[]);
    assert_eq!((rig.w.tick(), rig.occ("t:work").status), (3, OccurrenceStatus::Suspended), "the tick before its deadline");
    rig.tick(&[]);
    assert_eq!(rig.w.tick(), 4, "the deadline itself");
    let expired = rig.occ("t:work");
    assert_eq!((expired.status, expired.outcome_id.as_deref(), expired.deadline_tick), (OccurrenceStatus::Expired, None, Some(4)));
    assert_eq!(rig.dom.outbox[&work.request_ids[0]].status, RequestStatus::Expired, "its request expires with it");
    let records = rig.events("node.expired");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].occurrence_id.as_deref(), Some(work.occurrence_id.as_str()));
    assert_eq!(records[0].payload.get("deadline_tick").and_then(Value::as_int), Some(4));
    // A result after that is recorded and changes nothing (spec 16.2).
    rig.input("cmd:late", "core:record_task_result", Value::map([("request_id", work.request_ids[0].as_str().into()), ("status", "completed".into())])).unwrap();
    assert_eq!(rig.occ("t:work").status, OccurrenceStatus::Expired);
    assert_eq!(rig.events("request.late_result").len(), 1);
    let back = rig.restored();
    assert_eq!(back.instances[&rig.inst].occurrences[&work.occurrence_id].status, OccurrenceStatus::Expired);
    assert_eq!(back.outbox[&work.request_ids[0]].status, RequestStatus::Expired);
}

#[test]
fn a_suspended_occurrence_is_invalidated_by_its_rule_and_its_request_is_asked_to_cancel() {
    let mut rig = Rig::suspended();
    let work = rig.occ("t:work");
    // The rule is read in every epoch; while its condition is not true nothing happens.
    rig.tick(&[]);
    assert_eq!(rig.occ("t:work").status, OccurrenceStatus::Suspended);
    rig.tick(&[("t:void", true.into())]);
    let invalidated = rig.occ("t:work");
    assert_eq!(invalidated.status, OccurrenceStatus::Invalidated);
    assert_eq!(rig.dom.outbox[&work.request_ids[0]].status, RequestStatus::CancelRequested, "what the receiver did is not assumed undone");
    let records = rig.events("node.invalidated");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].occurrence_id.as_deref(), Some(work.occurrence_id.as_str()));
    assert_eq!(records[0].payload.get("edge_id"), Some(&Value::Null), "by its own rule, not an edge");
    assert!(records[0].payload.get("condition").and_then(Value::as_list).map_or(false, |l| !l.is_empty()), "the rule's leaves are recorded: {:?}", records[0].payload);
    // Terminal: nothing reopens it, and the token it held is gone with it.
    rig.tick(&[("t:void", false.into())]);
    assert_eq!(rig.occ("t:work").status, OccurrenceStatus::Invalidated);
    assert_eq!(rig.events("node.invalidated").len(), 1);
    let back = rig.restored();
    let w = &back.instances[&rig.inst].occurrences[&work.occurrence_id];
    assert_eq!((w.status, w.suspension_tokens.len()), (OccurrenceStatus::Invalidated, 1), "the record is the record that was saved");
    assert_eq!(back.outbox[&work.request_ids[0]].status, RequestStatus::CancelRequested);
}

#[test]
fn a_suspended_occurrence_is_cancelled_by_authority_and_its_request_is_asked_to_cancel() {
    let mut rig = Rig::suspended();
    let work = rig.occ("t:work");
    let before = rig.dom.state_hash();
    let err = rig.input("cmd:x", "core:cancel_occurrence", Value::map([("instance_id", rig.inst.as_str().into()), ("occurrence_id", "occurrence:999".into())])).unwrap_err();
    assert_eq!(err.code, nexus::ErrorCode::UnknownReference, "{err}");
    assert_eq!(rig.dom.state_hash(), before);
    rig.input("cmd:cancel", "core:cancel_occurrence", Value::map([("instance_id", rig.inst.as_str().into()), ("occurrence_id", work.occurrence_id.as_str().into()), ("reason", "called off".into())])).unwrap();
    assert_eq!(rig.occ("t:work").status, OccurrenceStatus::Cancelled);
    assert_eq!(rig.dom.outbox[&work.request_ids[0]].status, RequestStatus::CancelRequested);
    let records = rig.events("node.cancelled");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].payload, Value::map([("occurrence_id", work.occurrence_id.as_str().into()), ("reason", "called off".into())]));
    // A second cancellation is refused: a terminal occurrence does not reopen.
    let err = rig.input("cmd:again", "core:cancel_occurrence", Value::map([("instance_id", rig.inst.as_str().into()), ("occurrence_id", work.occurrence_id.as_str().into())])).unwrap_err();
    assert_eq!(err.code, nexus::ErrorCode::InvalidTransition, "{err}");
    let back = rig.restored();
    assert_eq!(back.instances[&rig.inst].occurrences[&work.occurrence_id].status, OccurrenceStatus::Cancelled);
    assert_eq!(back.journal.iter().filter(|e| e.event_type == JournalEventType::NodeCancelled.as_str()).count(), 1);
}
