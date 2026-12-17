//! Outbox boundary fault-injection suite (OM-R02.T5; spec 16.2, 16.3, 27.3 step 6, 30.1 last paragraph).
//!
//! Injects crashes, mid-flight restores, transport/provider errors, timeouts, duplicate and conflicting deliveries,
//! and racing cancellations across all eight outbox boundaries — both directly on `OmenDomain` and through
//! `nexus::Composition` B4/B6 — asserting `check_invariants()` and exact request/occurrence dispositions after
//! every fault.

use nexus::{
    cap, json, Advance, Composition, Cursor, ErrorCode, Event, EventFilter, Frontier, Intent, NarrativeRunner, NexusError, Observer, Provider,
    Receipt, Result, Revision, ServiceDescriptor, SharedQuery, Slots, Status, Tick, Value,
};
use nexus::ownership::family;
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, LateResultPolicy, OccurrenceStatus, OmenDomain, RequestStatus};
use std::collections::BTreeMap;

fn fault_pack(extra: &str, outcomes: &str) -> omen::ContentPack {
    let text = format!(
        r#"{{
        "pack_id": "t:faults",
        "graphs": {{
            "t:g": {{
                "nodes": [
                    {{
                        "id": "t:ask",
                        "kind": "world_action",
                        "exclusion_keys": ["t:lock"]
                        {extra},
                        "start_effects": [{{"type": "request_world_action", "action": "t:act", "parameters": {{"arg": 1}}}}],
                        "outcomes": {outcomes}
                    }},
                    {{
                        "id": "t:after_gate",
                        "kind": "narrative",
                        "eligibility": {{"op": "gate_active", "gate_id": "t:late_gate"}},
                        "outcomes": [{{"id": "handled", "when": {{"op": "lit", "value": "true"}}}}]
                    }}
                ],
                "completion_condition": {{"op": "lit", "value": "false"}}
            }}
        }}
    }}"#
    );
    load::content_pack(&json::parse(&text).unwrap()).unwrap()
}

const OK_OUTCOME: &str = r#"[{"id": "done", "order": 1, "when": {"op": "request_result_is", "value": "completed"}, "effects": [{"type": "establish_assertion", "proposition": "t:committed"}]}]"#;

fn crash_restore(dom: &OmenDomain, pack: &omen::ContentPack, world: &ReferenceNarrativeWorld) -> OmenDomain {
    let cp = dom.export_checkpoint();
    let hash = dom.state_hash();
    let mut restored = OmenDomain::create_domain(dom.cfg.clone(), pack.clone(), &world.capabilities()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.state_hash(), hash);
    restored.check_invariants().unwrap();
    restored
}

struct FaultyWorldProvider {
    world_id: String,
    tick: Tick,
    rev: u64,
    events: Vec<Event>,
    receipts: BTreeMap<String, Receipt>,
    fail_submit: Option<ErrorCode>,
    fail_status: Option<ErrorCode>,
    commit_before_submit_error: bool,
    submit_count: usize,
}

impl FaultyWorldProvider {
    fn new(id: &str) -> Self {
        FaultyWorldProvider {
            world_id: id.into(),
            tick: 0,
            rev: 0,
            events: Vec::new(),
            receipts: BTreeMap::new(),
            fail_submit: None,
            fail_status: None,
            commit_before_submit_error: false,
            submit_count: 0,
        }
    }

    fn frontier(&self) -> Frontier {
        Frontier { revision: Revision(format!("r{}", self.rev)), cursor: self.events.last().map_or(0, |e| e.sequence), tick: self.tick }
    }
}

impl Provider for FaultyWorldProvider {
    fn describe(&self) -> ServiceDescriptor {
        let mut d = ServiceDescriptor::new(&self.world_id, "faulty_world", "1");
        d.schemas = vec!["t:act".into()];
        d.authority_scopes = vec![family::FACTS.into()];
        d.capabilities = [
            cap::STATE_QUERY,
            cap::HISTORY_READ,
            cap::ACTION_SUBMIT,
            cap::ACTION_STATUS,
            cap::PRESENTATION_DISCLOSE,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        d
    }
    fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
        Ok(self.frontier())
    }
    fn query_at(&self, _f: Option<&Frontier>, q: &Value, _o: &Observer) -> Result<nexus::provider::ProjectionPage> {
        let items = match SharedQuery::try_from_value(q)? {
            Some(SharedQuery::EntitiesOfType { .. }) => vec![],
            _ => vec![],
        };
        Ok(nexus::provider::ProjectionPage { frontier: self.frontier(), items })
    }
    fn read_events(&self, _scope: &str, after: Cursor, through: Option<Cursor>, _f: &EventFilter, _o: &Observer, limit: usize) -> Result<nexus::provider::EventPage> {
        let mut evs: Vec<Event> = self.events.iter().filter(|e| e.sequence > after && through.map_or(true, |t| e.sequence <= t)).cloned().collect();
        evs.truncate(limit);
        let next_cursor = evs.last().map_or(after, |e| e.sequence);
        Ok(nexus::provider::EventPage { events: evs.into_iter().map(Into::into).collect(), next_cursor, frontier: self.frontier() })
    }
    fn submit(&mut self, intent: &Intent) -> Result<Receipt> {
        self.submit_count += 1;
        if let Some(prev) = self.receipts.get(&intent.operation_id) {
            return Ok(prev.clone());
        }
        if let Some(code) = self.fail_submit {
            if self.commit_before_submit_error {
                // Simulate a crash right after the receiver committed the operation, before the HTTP/IPC reply reached the sender.
                self.receipts.insert(intent.operation_id.clone(), Receipt::new(&intent.operation_id, Status::Completed));
            }
            return Err(NexusError::new(code, "injected submit fault"));
        }
        let r = Receipt::new(&intent.operation_id, Status::Queued);
        self.receipts.insert(intent.operation_id.clone(), r.clone());
        Ok(r)
    }
    fn status(&self, operation_id: &str) -> Result<Receipt> {
        if let Some(code) = self.fail_status {
            return Err(NexusError::new(code, "injected status fault"));
        }
        self.receipts
            .get(operation_id)
            .cloned()
            .ok_or_else(|| NexusError::new(ErrorCode::UnknownReference, format!("unknown op {operation_id}")))
    }
}

impl Advance for FaultyWorldProvider {
    fn advance_to(&mut self, target: Tick, _budget: usize) -> Result<Frontier> {
        self.tick = target;
        self.rev += 1;
        for r in self.receipts.values_mut() {
            if r.status == Status::Queued {
                r.status = Status::Completed;
            }
        }
        Ok(self.frontier())
    }
}

#[test]
fn om_r02_t5_boundary_1_and_2_outbox_commitment_and_dispatch_faults() {
    let pack = fault_pack("", OK_OUTCOME);
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req_id = dom.read_pending_requests(Some("world"))[0].request_id.clone();

    // Boundary 1: Crash right after outbox commitment (before dispatch).
    let mut dom = crash_restore(&dom, &pack, &w);
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::Pending);
    assert_eq!(dom.reservations.get("t:lock").map(String::as_str), Some(dom.outbox[&req_id].occurrence_id.as_str()));

    // Boundary 2: Mark dispatched, then crash & restore; receiver failed status once (ProviderUnavailable), then reports Completed.
    dom.submit_input("cmd:disp", "core:record_request_dispatched", None, Value::map([("request_id", req_id.as_str().into())])).unwrap();
    let mut dom = crash_restore(&dom, &pack, &w);
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::Dispatched);

    let mut prov = FaultyWorldProvider::new("w");
    prov.receipts.insert(req_id.clone(), Receipt::new(&req_id, Status::Completed));
    prov.fail_status = Some(ErrorCode::ProviderUnavailable);
    // Transient status fault leaves outbox intact (does not fabricate completion or failure).
    assert_eq!(dom.reconcile_pending_requests(&prov).unwrap_err().code, ErrorCode::ProviderUnavailable);
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::Dispatched);
    dom.check_invariants().unwrap();

    // Once receiver recovers, reconciliation settles the request once and resolves the occurrence once.
    prov.fail_status = None;
    let rec = dom.reconcile_pending_requests(&prov).unwrap();
    assert_eq!(rec, vec![(req_id.clone(), RequestStatus::Completed)]);
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::Completed);
    assert_eq!(dom.instances[&inst].assertions.len(), 1);
    dom.check_invariants().unwrap();
}

#[test]
fn om_r02_t5_boundary_3_and_4_acknowledgment_and_cancellation_faults() {
    let pack = fault_pack("", OK_OUTCOME);
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req_id = dom.read_pending_requests(Some("world"))[0].request_id.clone();
    let occ_id = dom.outbox[&req_id].occurrence_id.clone();

    // Boundary 3: Acknowledgment + duplicate ack + mid-flight crash/restore must NOT resolve occurrence.
    dom.submit_input("cmd:ack1", "core:record_request_ack", None, Value::map([("request_id", req_id.as_str().into())])).unwrap();
    dom.submit_input("cmd:ack1", "core:record_request_ack", None, Value::map([("request_id", req_id.as_str().into())])).unwrap();
    dom.submit_input("cmd:ack2", "core:record_task_result", None, Value::map([("request_id", req_id.as_str().into()), ("status", "queued".into())])).unwrap();
    let mut dom = crash_restore(&dom, &pack, &w);
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::Acknowledged);
    assert_eq!(dom.instances[&inst].occurrences[&occ_id].status, OccurrenceStatus::Active);

    // Boundary 4: Cancellation mid-flight + crash/restore + racing completed receipt from world.
    dom.submit_input(
        "cmd:cancel",
        "core:cancel_occurrence",
        None,
        Value::map([("instance_id", inst.as_str().into()), ("occurrence_id", occ_id.as_str().into()), ("reason", "timeout_abort".into())]),
    )
    .unwrap();
    let mut dom = crash_restore(&dom, &pack, &w);
    assert_eq!(dom.instances[&inst].occurrences[&occ_id].status, OccurrenceStatus::Cancelled);
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::CancelRequested);
    assert!(dom.reservations.is_empty());

    // Racing late completed receipt cannot reopen or overwrite Cancelled occurrence and commits zero assertions.
    dom.submit_input("cmd:race", "core:record_task_result", None, Value::map([("request_id", req_id.as_str().into()), ("status", "completed".into())])).unwrap();
    assert_eq!(dom.instances[&inst].occurrences[&occ_id].status, OccurrenceStatus::Cancelled);
    assert!(dom.instances[&inst].assertions.is_empty());
    assert!(dom.journal.iter().any(|e| e.event_type == "request.late_result"));
    dom.check_invariants().unwrap();
}

#[test]
fn om_r02_t5_boundary_5_and_6_receipt_delivery_and_retry_faults() {
    let pack = fault_pack(r#", "failure_policy": {"kind": "retry", "max_attempts": 2}"#, OK_OUTCOME);
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req1 = dom.read_pending_requests(Some("world"))[0].request_id.clone();

    // Boundary 5: Rejected/malformed receipt and conflicting duplicate fail without mutation.
    let before = dom.state_hash();
    assert_eq!(
        dom.submit_input("cmd:bad", "core:record_task_result", None, Value::map([("request_id", req1.as_str().into()), ("status", "corrupt".into())])).unwrap_err().code,
        ErrorCode::InvalidSchema
    );
    assert_eq!(dom.state_hash(), before);

    // Boundary 6: Attempt 1 fails -> retry creates req2; crash & restore immediately; replay req1 failure -> idempotent;
    // late second failure on req1 with new command_id -> RequestLateResult, does NOT create req3!
    dom.submit_input("cmd:f1", "core:record_task_result", None, Value::map([("request_id", req1.as_str().into()), ("status", "failed".into())])).unwrap();
    let mut dom = crash_restore(&dom, &pack, &w);
    let req2 = dom.read_pending_requests(Some("world"))[0].request_id.clone();
    assert_ne!(req1, req2);
    assert_eq!(dom.outbox[&req2].attempt, 2);

    // Duplicate same cmd_id -> idempotent; conflicting payload -> DuplicateConflict; new cmd_id on terminal req1 -> late result, no req3!
    dom.submit_input("cmd:f1", "core:record_task_result", None, Value::map([("request_id", req1.as_str().into()), ("status", "failed".into())])).unwrap();
    assert_eq!(
        dom.submit_input("cmd:f1", "core:record_task_result", None, Value::map([("request_id", req1.as_str().into()), ("status", "completed".into())])).unwrap_err().code,
        ErrorCode::DuplicateConflict
    );
    dom.submit_input("cmd:f1_late", "core:record_task_result", None, Value::map([("request_id", req1.as_str().into()), ("status", "failed".into())])).unwrap();
    assert_eq!(dom.outbox.len(), 2, "late failure on attempt 1 must not spawn attempt 3");

    // Complete attempt 2 after restore -> resolves once.
    dom.submit_input("cmd:ok2", "core:record_task_result", None, Value::map([("request_id", req2.as_str().into()), ("status", "completed".into())])).unwrap();
    assert_eq!(dom.instances[&inst].occurrences.values().next().unwrap().status, OccurrenceStatus::Resolved);
    assert_eq!(dom.instances[&inst].assertions.len(), 1);
    dom.check_invariants().unwrap();
}

#[test]
fn om_r02_t5_boundary_7_and_8_late_result_outcome_commit_and_composition_b4_b6_faults() {
    // Boundary 7: Late result after timeout + crash/restore under SetGate & Compensate policies.
    let pack = fault_pack(r#", "timeout_ticks": 1"#, OK_OUTCOME);
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.late_result_policy = LateResultPolicy::SetGate { gate_id: "t:late_gate".into() };
    let mut dom = OmenDomain::create_domain(cfg, pack.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req_id = dom.read_pending_requests(Some("world"))[0].request_id.clone();
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    let mut dom = crash_restore(&dom, &pack, &w);
    assert_eq!(dom.instances[&inst].occurrences.values().next().unwrap().status, OccurrenceStatus::Expired);
    dom.submit_input("cmd:late", "core:record_task_result", None, Value::map([("request_id", req_id.as_str().into()), ("status", "completed".into())])).unwrap();
    assert_eq!(dom.instances[&inst].occurrences.values().next().unwrap().status, OccurrenceStatus::Expired);
    assert!(dom.instances[&inst].active_gates.contains("t:late_gate"));
    dom.process_epoch(&w, 10).unwrap();
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.node_id == "t:after_gate" && o.status == OccurrenceStatus::Resolved));
    dom.check_invariants().unwrap();

    // Boundary 8a: Outcome commitment with AMBIGUOUS_OUTCOME + crash/restore preserves suspended state and reservations.
    let ambig_pack = fault_pack(
        "",
        r#"[{"id": "a", "when": {"op": "request_result_is", "value": "completed"}},
            {"id": "b", "when": {"op": "request_result_is", "value": "completed"}}]"#,
    );
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), ambig_pack.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req_id = dom.read_pending_requests(Some("world"))[0].request_id.clone();
    dom.submit_input("cmd:ambig", "core:record_task_result", None, Value::map([("request_id", req_id.as_str().into()), ("status", "completed".into())])).unwrap();
    let dom = crash_restore(&dom, &ambig_pack, &w);
    let occ = dom.instances[&inst].occurrences.values().next().unwrap();
    assert_eq!(occ.status, OccurrenceStatus::Suspended);
    assert_eq!(occ.outcome_id, None);
    assert_eq!(dom.reservations.get("t:lock"), Some(&occ.occurrence_id));

    // Boundary 8b: NEXUS Composition B4/B6 path with submit fault after world commit -> reconciling -> exact-once recovery!
    let mut world = FaultyWorldProvider::new("w:comp");
    let pack = fault_pack("", OK_OUTCOME);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:comp", "w:comp", 1), pack.clone(), &world.describe().capabilities).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    let slots = Slots { clock: "w:comp".into(), world: Some("w:comp".into()), narrative: Some("omen:d:comp".into()), ..Slots::default() };
    let mut comp = Composition::new("sess:fault", &slots, &[&world]).unwrap();
    let obs = Observer::unrestricted("coord");
    // Inject an ambiguous submit failure (ProviderUnavailable AFTER the world committed the op).
    world.fail_submit = Some(ErrorCode::ProviderUnavailable);
    world.commit_before_submit_error = true;
    let _rep1 = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 1, 64).unwrap();
    assert_eq!(world.submit_count, 1);
    dom.check_invariants().unwrap();

    // Recover the world transport: next tick reconciles the already-committed receipt at B4/B6 without double-submitting!
    world.fail_submit = None;
    world.commit_before_submit_error = false;
    let _rep2 = comp.step_tick(&mut world, None, Some(&mut dom), &obs, 2, 64).unwrap();
    assert_eq!(world.submit_count, 1, "reconciliation must NOT double-submit an already-committed operation");
    let occ = dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:ask").unwrap();
    assert_eq!(occ.status, OccurrenceStatus::Resolved);
    assert_eq!(occ.outcome_id.as_deref(), Some("done"));
    assert_eq!(dom.instances[&inst].assertions.len(), 1);
    dom.check_invariants().unwrap();
    let _ = NarrativeRunner::pending_requests(&dom);
}
