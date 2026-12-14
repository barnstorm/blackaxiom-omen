//! How a request's result becomes an outcome (spec 16.1, 16.3): ambiguous outcomes suspend resolution (AT-19), a
//! queued acknowledgment resolves nothing (AT-20), and a result that matches no outcome takes the node's failure
//! policy, which resolves or retries without unauthorized state changes (AT-24).

use nexus::{ErrorCode, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, OccurrenceStatus, OmenDomain, RequestStatus};
use std::collections::BTreeMap;

fn pack(node_extra: &str, outcomes: &str) -> String {
    format!(
        r#"{{"pack_id": "t:pack", "graphs": {{"t:g": {{
        "nodes": [
            {{"id": "t:ask", "kind": "world_action", "exclusion_keys": ["t:k"] {node_extra},
              "start_effects": [{{"type": "request_world_action", "action": "t:summon", "parameters": {{"who": "p:1"}}}}],
              "outcomes": {outcomes}}},
            {{"id": "t:after", "eligibility": {{"op": "outcome_is", "node": "t:ask", "outcome": "came"}}}}
        ],
        "completion_condition": {{"op": "lit", "value": "false"}}
    }}}}}}"#
    )
}

const CAME: &str = r#"[{"id": "came", "when": {"op": "request_result_is", "value": "completed"}}]"#;

fn start(json: &str) -> (OmenDomain, ReferenceNarrativeWorld, String) {
    let pack = load::content_pack(&nexus::json::parse(json).unwrap()).unwrap();
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    (dom, w, inst)
}

fn ask(dom: &OmenDomain, inst: &str) -> omen::Occurrence {
    dom.instances[inst].occurrences.values().find(|o| o.node_id == "t:ask").unwrap().clone()
}

fn result(dom: &mut OmenDomain, cmd: &str, request: &str, status: &str) -> nexus::Result<nexus::Receipt> {
    dom.submit_input(cmd, "core:record_task_result", None, Value::map([("request_id", request.into()), ("status", status.into())]))
}

fn journal(dom: &OmenDomain, t: &str) -> Vec<Value> {
    dom.journal.iter().filter(|e| e.event_type == t).map(|e| e.payload.clone()).collect()
}

#[test]
fn at19_ambiguous_matching_outcomes_suspend_resolution_and_commit_no_outcome() {
    let both = r#"[{"id": "came", "when": {"op": "request_result_is", "value": "completed"}},
                   {"id": "fled", "when": {"op": "request_result_is", "value": "completed"}}]"#;
    let (mut dom, w, inst) = start(&pack("", both));
    let req = ask(&dom, &inst).request_ids[0].clone();
    // The result is accepted: the provider did its work and the domain records it.
    result(&mut dom, "cmd:r", &req, "completed").expect("an ambiguous outcome is the content's problem, not the input's");
    let occ = ask(&dom, &inst);
    assert_eq!(occ.status, OccurrenceStatus::Suspended, "resolution is suspended");
    assert_eq!(occ.outcome_id, None, "no arbitrary outcome is committed");
    assert_eq!(dom.outbox[&req].status, RequestStatus::Completed, "the result is kept on its request");
    assert_eq!(journal(&dom, "outcome.ambiguous"), vec![Value::map([("code", "AMBIGUOUS_OUTCOME".into())])]);
    assert!(journal(&dom, "node.resolved").is_empty());
    // The key stays with the suspended occurrence and nothing that waits on an outcome starts.
    assert_eq!(dom.reservations.get("t:k"), Some(&occ.occurrence_id));
    dom.process_epoch(&w, 10).unwrap();
    assert!(dom.instances[&inst].occurrences.values().all(|o| o.node_id != "t:after"));

    // With an order the same result commits the first.
    let ordered = r#"[{"id": "came", "order": 1, "when": {"op": "request_result_is", "value": "completed"}},
                      {"id": "fled", "order": 2, "when": {"op": "request_result_is", "value": "completed"}}]"#;
    let (mut dom, _, inst) = start(&pack("", ordered));
    let req = ask(&dom, &inst).request_ids[0].clone();
    result(&mut dom, "cmd:r", &req, "completed").unwrap();
    assert_eq!(ask(&dom, &inst).outcome_id.as_deref(), Some("came"));
}

#[test]
fn at20_a_queued_acknowledgment_does_not_resolve_an_occurrence() {
    let (mut dom, _, inst) = start(&pack("", CAME));
    let req = ask(&dom, &inst).request_ids[0].clone();
    dom.submit_input("cmd:ack", "core:record_request_ack", None, Value::map([("request_id", req.as_str().into())])).unwrap();
    result(&mut dom, "cmd:queued", &req, "queued").unwrap();
    assert_eq!(dom.outbox[&req].status, RequestStatus::Acknowledged);
    assert_eq!(ask(&dom, &inst).status, OccurrenceStatus::Active);
    assert!(journal(&dom, "node.resolved").is_empty() && journal(&dom, "node.failed").is_empty());
    result(&mut dom, "cmd:done", &req, "completed").unwrap();
    assert_eq!(ask(&dom, &inst).outcome_id.as_deref(), Some("came"));
}

#[test]
fn at24_by_default_a_rejected_request_that_matches_no_outcome_fails_its_occurrence() {
    let (mut dom, w, inst) = start(&pack("", CAME));
    let req = ask(&dom, &inst).request_ids[0].clone();
    result(&mut dom, "cmd:r", &req, "failed").unwrap();
    let occ = ask(&dom, &inst);
    assert_eq!(occ.status, OccurrenceStatus::Failed);
    assert_eq!(occ.outcome_id, None);
    assert!(dom.reservations.is_empty(), "the key is released");
    assert_eq!(
        journal(&dom, "node.failed"),
        vec![Value::map([("occurrence_id", occ.occurrence_id.as_str().into()), ("request_id", req.as_str().into()), ("status", "failed".into())])]
    );
    // Nothing the outcome would have authorized happens.
    dom.process_epoch(&w, 10).unwrap();
    assert!(dom.instances[&inst].occurrences.values().all(|o| o.node_id != "t:after"));
}

#[test]
fn at24_a_retry_policy_asks_again_under_a_new_request_id_and_keeps_every_attempt() {
    let (mut dom, _, inst) = start(&pack(r#", "failure_policy": {"kind": "retry", "max_attempts": 2}"#, CAME));
    let first = ask(&dom, &inst).request_ids[0].clone();
    result(&mut dom, "cmd:r1", &first, "failed").unwrap();
    let occ = ask(&dom, &inst);
    assert_eq!(occ.status, OccurrenceStatus::Active, "the occurrence goes on");
    assert_eq!(occ.request_ids.len(), 2, "both attempts are kept");
    let second = occ.request_ids[1].clone();
    assert_ne!(second, first, "a new semantic attempt has a new request id");
    let (a, b) = (&dom.outbox[&first], &dom.outbox[&second]);
    assert_eq!((a.attempt, b.attempt), (1, 2));
    assert_eq!((a.status, b.status), (RequestStatus::Failed, RequestStatus::Pending));
    assert_eq!((&b.action_type, &b.parameters, &b.payload_hash), (&a.action_type, &a.parameters, &a.payload_hash));
    assert_eq!(
        journal(&dom, "request.retried"),
        vec![Value::map([("request_id", second.as_str().into()), ("previous_request_id", first.as_str().into()), ("attempt", 2.into())])]
    );
    assert_eq!(dom.read_pending_requests(Some("world")).iter().map(|r| r.request_id.clone()).collect::<Vec<_>>(), vec![second.clone()]);
    // The second attempt succeeds and the occurrence resolves once.
    result(&mut dom, "cmd:r2", &second, "completed").unwrap();
    assert_eq!(ask(&dom, &inst).outcome_id.as_deref(), Some("came"));

    // When the attempts run out the occurrence fails.
    let (mut dom, _, inst) = start(&pack(r#", "failure_policy": {"kind": "retry", "max_attempts": 2}"#, CAME));
    let first = ask(&dom, &inst).request_ids[0].clone();
    result(&mut dom, "cmd:r1", &first, "failed").unwrap();
    let second = ask(&dom, &inst).request_ids[1].clone();
    result(&mut dom, "cmd:r2", &second, "expired").unwrap();
    let occ = ask(&dom, &inst);
    assert_eq!((occ.status, occ.request_ids.len()), (OccurrenceStatus::Failed, 2));
}

#[test]
fn at24_a_resolve_policy_commits_its_outcome_and_its_effects() {
    let outcomes = r#"[{"id": "came", "when": {"op": "request_result_is", "value": "completed"}},
                       {"id": "refused", "when": {"op": "lit", "value": "false"}, "effects": [{"type": "establish_assertion", "proposition": "t:refused"}]}]"#;
    let (mut dom, _, inst) = start(&pack(r#", "failure_policy": {"kind": "resolve", "outcome": "refused"}"#, outcomes));
    let req = ask(&dom, &inst).request_ids[0].clone();
    result(&mut dom, "cmd:r", &req, "failed").unwrap();
    let occ = ask(&dom, &inst);
    assert_eq!((occ.status, occ.outcome_id.as_deref()), (OccurrenceStatus::Failed, Some("refused")));
    assert!(dom.instances[&inst].assertions.values().any(|a| a.proposition == "t:refused"));
}

#[test]
fn at24_suspend_and_invalidate_policies_end_or_hold_the_occurrence_as_they_say() {
    let (mut dom, _, inst) = start(&pack(r#", "failure_policy": "suspend""#, CAME));
    let req = ask(&dom, &inst).request_ids[0].clone();
    result(&mut dom, "cmd:r", &req, "failed").unwrap();
    assert_eq!(ask(&dom, &inst).status, OccurrenceStatus::Suspended);
    assert_eq!(journal(&dom, "node.suspended").len(), 1);

    let (mut dom, _, inst) = start(&pack(r#", "failure_policy": "invalidate""#, CAME));
    let req = ask(&dom, &inst).request_ids[0].clone();
    result(&mut dom, "cmd:r", &req, "failed").unwrap();
    assert_eq!(ask(&dom, &inst).status, OccurrenceStatus::Invalidated);
    assert!(dom.reservations.is_empty());
    assert_eq!(journal(&dom, "node.invalidated").len(), 1);
}

#[test]
fn a_failure_policy_is_content_and_one_the_runtime_does_not_know_is_refused() {
    for (extra, code) in [
        (r#", "failure_policy": "shrug""#, ErrorCode::InvalidSchema),
        (r#", "failure_policy": {"kind": "retry", "max_attempts": 0}"#, ErrorCode::InvalidSchema),
        (r#", "failure_policy": {"kind": "resolve"}"#, ErrorCode::InvalidSchema),
        (r#", "failure_policy": {"kind": "substitute", "max_substitutions": 0}"#, ErrorCode::InvalidSchema),
    ] {
        let err = load::content_pack(&nexus::json::parse(&pack(extra, CAME)).unwrap()).unwrap_err();
        assert_eq!(err.code, code, "{extra}: {}", err.message);
    }
    let p = load::content_pack(&nexus::json::parse(&pack(r#", "failure_policy": {"kind": "resolve", "outcome": "t:nope"}"#, CAME)).unwrap()).unwrap();
    let report = OmenDomain::validate_content(&p);
    assert!(report.diagnostics.iter().any(|d| d.code == "UNKNOWN_REFERENCE" && d.message.contains("t:nope")), "{:?}", report.diagnostics);
}

#[test]
fn om_r02_t2_malformed_wrong_adapter_unauthorized_and_stale_results_are_refused() {
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.authorized_issuers.insert("world:adapter".into());
    cfg.authorized_issuers.insert("host:adapter".into());
    cfg.authorized_issuers.insert("disclosure:adapter".into());
    cfg.adapter_issuers.insert("world".into(), ["world:adapter".to_string()].into_iter().collect());
    cfg.adapter_issuers.insert("disclosure".into(), ["disclosure:adapter".to_string()].into_iter().collect());
    let pack = load::content_pack(&nexus::json::parse(&pack(
        "",
        r#"[{"id": "came", "when": {"op": "request_result_is", "value": "completed"},
             "effects": [{"type": "establish_assertion", "proposition": "t:effect_ran"}]}]"#,
    )).unwrap()).unwrap();
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(cfg, pack, &w.capabilities()).unwrap();
    let inst = dom.submit_input_as("cmd:inst", "core:instantiate_graph", "host:adapter", None, Value::map([("graph_id", "t:g".into())])).unwrap().message;
    dom.process_epoch(&w, 10).unwrap();
    let req = ask(&dom, &inst).request_ids[0].clone();
    let rev_before = dom.revision;

    // 1. AcknowledgeDisclosure on a non-disclosure ("world") request must fail without recording a disclosure or resolving.
    let err = dom
        .submit_input_as("cmd:wrong_ack", "core:acknowledge_disclosure", "disclosure:adapter", None, Value::map([("request_id", req.as_str().into())]))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidTransition, "world request cannot be acknowledged as disclosure: {}", err.message);
    assert!(dom.instances[&inst].disclosures.is_empty());
    assert_eq!(ask(&dom, &inst).status, OccurrenceStatus::Active);
    assert_eq!(dom.revision, rev_before);

    // 2. RecordTaskResult with malformed/unknown status must fail InvalidSchema (not coerce to Acknowledged).
    for bad_status in ["bogus", "", "done", "success"] {
        let err = dom
            .submit_input_as(
                &format!("cmd:bad:{bad_status}"),
                "core:record_task_result",
                "world:adapter",
                None,
                Value::map([("request_id", req.as_str().into()), ("status", bad_status.into())]),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidSchema, "status {bad_status:?} must fail InvalidSchema");
    }
    assert_eq!(dom.outbox[&req].status, RequestStatus::Pending);
    assert_eq!(dom.revision, rev_before);

    // 3. Unauthorized adapter issuer (host:adapter attempting to resolve a "world" request) is refused NotAuthorised.
    let err = dom
        .submit_input_as(
            "cmd:wrong_issuer",
            "core:record_task_result",
            "host:adapter",
            None,
            Value::map([("request_id", req.as_str().into()), ("status", "completed".into())]),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotAuthorised);
    assert_eq!(ask(&dom, &inst).status, OccurrenceStatus::Active);
    assert_eq!(dom.revision, rev_before);

    // 4. Stale expected_revision via Provider::submit is refused RevisionConflict without mutating state.
    let domain_id = nexus::Provider::describe(&dom).instance_id;
    let stale_intent = nexus::Intent {
        operation_id: "cmd:stale_res".into(),
        issuer_id: "world:adapter".into(),
        actor_ref: None,
        action_type: "core:record_task_result".into(),
        schema_version: 1,
        effective_tick: None,
        expected_revisions: BTreeMap::from([(domain_id.clone(), "r0".to_string())]),
        execution_epoch: None,
        parameters: Value::map([("request_id", req.as_str().into()), ("status", "completed".into())]),
    };
    assert_eq!(nexus::Provider::submit(&mut dom, &stale_intent).unwrap_err().code, ErrorCode::RevisionConflict);
    assert_eq!(ask(&dom, &inst).status, OccurrenceStatus::Active);

    // 5. Authorized completion resolves once and produces exactly one assertion.
    let ok_intent = nexus::Intent {
        operation_id: "cmd:ok_res".into(),
        expected_revisions: BTreeMap::from([(domain_id, format!("r{}", dom.revision))]),
        ..stale_intent
    };
    nexus::Provider::submit(&mut dom, &ok_intent).unwrap();
    assert_eq!(ask(&dom, &inst).status, OccurrenceStatus::Resolved);
    assert_eq!(dom.instances[&inst].assertions.len(), 1);

    // 6. Duplicate (same command_id) and late second result (new command_id) cannot repeat effects.
    nexus::Provider::submit(&mut dom, &ok_intent).unwrap();
    dom.submit_input_as(
        "cmd:late_res",
        "core:record_task_result",
        "world:adapter",
        None,
        Value::map([("request_id", req.as_str().into()), ("status", "completed".into())]),
    ).unwrap();
    assert_eq!(dom.instances[&inst].assertions.len(), 1, "effects must not repeat");
}

#[test]
fn om_r02_t4_frontier_aware_outcome_evaluation_and_resumed_cancelled_expired_results() {
    // 1. Outcome `when` condition reads a world fact at the current frontier (spec 16.1 step 7), NOT an empty dummy_world.
    let outcomes = r#"[
        {"id": "bonus", "order": 1, "when": {"op": "all", "args": [
            {"op": "request_result_is", "value": "completed"},
            {"op": "fact_equals", "key": "t:bonus", "value": true}
        ]}},
        {"id": "came", "order": 2, "when": {"op": "request_result_is", "value": "completed"}}
    ]"#;
    let p = load::content_pack(&nexus::json::parse(&pack("", outcomes)).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    w.set_fact("t:bonus", Value::Bool(true));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req = ask(&dom, &inst).request_ids[0].clone();
    // Via submit_input + process_epoch step 4:
    result(&mut dom, "cmd:r", &req, "completed").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(ask(&dom, &inst).outcome_id.as_deref(), Some("bonus"), "outcome must evaluate world fact against real frontier, not dummy_world");

    // And via submit_input_at_frontier directly with t:bonus = true -> resolves immediately to "bonus".
    let mut dom2 = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).unwrap();
    let inst2 = dom2.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom2.process_epoch(&w, 10).unwrap();
    let req2 = ask(&dom2, &inst2).request_ids[0].clone();
    dom2.submit_input_at_frontier(
        "cmd:r",
        "core:record_task_result",
        None,
        None,
        Value::map([("request_id", req2.as_str().into()), ("status", "completed".into())]),
        &w,
    )
    .unwrap();
    assert_eq!(ask(&dom2, &inst2).outcome_id.as_deref(), Some("bonus"));

    // 2. Resuming a suspended occurrence handles Cancelled and Expired request results (not just Completed/Failed).
    for term_status in ["cancelled", "expired"] {
        let susp_pack = r#"{"pack_id": "t:susp", "graphs": {"t:g": {
            "nodes": [
                {"id": "t:work", "kind": "world_action", "priority": 20,
                 "start_effects": [{"type": "request_world_action", "action": "t:do"}],
                 "outcomes": [{"id": "done", "when": {"op": "request_result_is", "value": "completed"}}]},
                {"id": "t:pause", "eligibility": {"op": "fact_equals", "key": "t:pause", "value": true},
                 "outcomes": [{"id": "paused", "when": {"op": "lit", "value": "true"}}]},
                {"id": "t:resume", "eligibility": {"op": "fact_equals", "key": "t:resume", "value": true},
                 "outcomes": [{"id": "resumed", "when": {"op": "lit", "value": "true"}}]}
            ],
            "edges": [
                {"id": "t:e_susp", "kind": "suspends", "source": "t:pause", "target": "t:work", "source_outcome": "paused", "token": "hold"},
                {"id": "t:e_res", "kind": "resumes", "source": "t:resume", "target": "t:work", "source_outcome": "resumed", "token": "hold"}
            ],
            "completion_condition": {"op": "lit", "value": "false"}
        }}}"#;
        let p = load::content_pack(&nexus::json::parse(susp_pack).unwrap()).unwrap();
        let mut w = ReferenceNarrativeWorld::new("w");
        let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).unwrap();
        let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
        dom.process_epoch(&w, 10).unwrap();
        let req = dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:work").unwrap().request_ids[0].clone();
        // Suspend t:work.
        w.set_fact("t:pause", Value::Bool(true));
        dom.process_epoch(&w, 10).unwrap();
        assert_eq!(dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:work").unwrap().status, OccurrenceStatus::Suspended);
        // Cancelled/expired result arrives while suspended.
        result(&mut dom, "cmd:term", &req, term_status).unwrap();
        assert_eq!(dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:work").unwrap().status, OccurrenceStatus::Suspended);
        // Resume t:work -> must now process the pending cancelled/expired result and transition to Failed (default failure policy)!
        w.set_fact("t:resume", Value::Bool(true));
        dom.process_epoch(&w, 10).unwrap();
        let work_occ = dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:work").unwrap();
        assert_eq!(work_occ.status, OccurrenceStatus::Failed, "resumed occurrence must process {term_status} result");
    }
}

#[test]
fn a_cancelled_request_is_recorded_as_dispatched_then_cancel_requested_then_cancelled() {
    // Spec 16.2, 22.1 (tw 542): request transitions pending -> dispatched -> cancel_requested -> cancelled,
    // persisting every state across checkpoint/restore.
    let p = load::content_pack(&nexus::json::parse(&pack(
        "",
        r#"[{"id": "came", "when": {"op": "request_result_is", "value": "completed"}}]"#,
    )).unwrap()).unwrap();
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let occ_id = ask(&dom, &inst).occurrence_id.clone();
    let req_id = ask(&dom, &inst).request_ids[0].clone();
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::Pending);

    // 1. pending -> dispatched
    dom.submit_input("cmd:disp", "core:record_request_dispatched", None, Value::map([("request_id", req_id.as_str().into())])).unwrap();
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::Dispatched);

    // 2. dispatched -> cancel_requested (via core:cancel_occurrence)
    dom.submit_input(
        "cmd:canc",
        "core:cancel_occurrence",
        None,
        Value::map([("instance_id", inst.as_str().into()), ("occurrence_id", occ_id.as_str().into()), ("reason", "retracted".into())]),
    ).unwrap();
    assert_eq!(dom.outbox[&req_id].status, RequestStatus::CancelRequested);
    assert_eq!(ask(&dom, &inst).status, OccurrenceStatus::Cancelled);

    // Persist mid-cancellation across save/restore.
    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.outbox[&req_id].status, RequestStatus::CancelRequested);

    // 3. cancel_requested -> cancelled (receiver confirms cancellation)
    result(&mut restored, "cmd:term", &req_id, "cancelled").unwrap();
    assert_eq!(restored.outbox[&req_id].status, RequestStatus::Cancelled);
    assert_eq!(ask(&restored, &inst).status, OccurrenceStatus::Cancelled);
    restored.check_invariants().unwrap();
}

#[test]
fn disclosure_request_carries_permitted_facts_perspective_and_ack_schema_validated_on_acknowledgment() {
    // Spec 18 (tw 545): "A disclosure request shall specify audience ID, content reference, permitted facts,
    // perspective, presentation parameters, and acknowledgment schema."
    let text = r#"{
        "pack_id": "t:disc",
        "graphs": {"t:g": {
            "nodes": [{
                "id": "t:brief",
                "kind": "disclose",
                "start_effects": [{
                    "type": "request_disclosure",
                    "audience": "audience:council",
                    "content": "briefing:missing_report",
                    "permitted_facts": ["fact:report_missing", "fact:witness_seen"],
                    "perspective": "inspector",
                    "parameters": {"tone": "formal"},
                    "ack_schema": {
                        "required": ["confirmed_by", "channel"],
                        "fields": {"confirmed_by": "string", "channel": "string", "receipt_num": "int"},
                        "additional_fields": false
                    }
                }],
                "outcomes": [{"id": "briefed", "when": {"op": "request_result_is", "value": "completed"}}]
            }],
            "completion_condition": {"op": "outcome_is", "node": "t:brief", "outcome": "briefed"}
        }}
    }"#;
    let p = load::content_pack(&nexus::json::parse(text).unwrap()).unwrap();
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();

    let req = dom.read_pending_requests(Some("disclosure")).remove(0);
    assert_eq!(req.parameters.get("audience_id").and_then(Value::as_str), Some("audience:council"));
    assert_eq!(req.parameters.get("content_ref").and_then(Value::as_str), Some("briefing:missing_report"));
    assert_eq!(
        req.parameters.get("permitted_facts"),
        Some(&Value::List(vec!["fact:report_missing".into(), "fact:witness_seen".into()]))
    );
    assert_eq!(req.parameters.get("perspective").and_then(Value::as_str), Some("inspector"));
    assert!(req.parameters.get("ack_schema").and_then(Value::as_map).is_some());

    let before = dom.state_hash();
    // 1. Missing acknowledgment payload refused InvalidSchema.
    let err = dom.submit_input("a:1", "core:acknowledge_disclosure", None, Value::map([("request_id", req.request_id.as_str().into())])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidSchema, "{err}");
    // 2. Missing required field ("channel") refused InvalidSchema.
    let err = dom.submit_input(
        "a:2",
        "core:acknowledge_disclosure",
        None,
        Value::map([("request_id", req.request_id.as_str().into()), ("acknowledgment", Value::map([("confirmed_by", "clerk".into())]))]),
    ).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidSchema, "{err}");
    // 3. Wrong field type ("receipt_num": "not_an_int") refused InvalidSchema.
    let err = dom.submit_input(
        "a:3",
        "core:acknowledge_disclosure",
        None,
        Value::map([
            ("request_id", req.request_id.as_str().into()),
            ("acknowledgment", Value::map([("confirmed_by", "clerk".into()), ("channel", "scroll".into()), ("receipt_num", "oops".into())])),
        ]),
    ).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidSchema, "{err}");
    // 4. Disallowed extra field refused InvalidSchema.
    let err = dom.submit_input(
        "a:4",
        "core:acknowledge_disclosure",
        None,
        Value::map([
            ("request_id", req.request_id.as_str().into()),
            ("acknowledgment", Value::map([("confirmed_by", "clerk".into()), ("channel", "scroll".into()), ("rogue", true.into())])),
        ]),
    ).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidSchema, "{err}");
    assert_eq!(dom.state_hash(), before, "rejected acknowledgments must not mutate state");

    // 5. Valid acknowledgment conforms to schema, completes disclosure, and persists across save/restore.
    let ack = Value::map([("confirmed_by", "clerk".into()), ("channel", "scroll".into()), ("receipt_num", 42.into())]);
    dom.submit_input(
        "a:ok",
        "core:acknowledge_disclosure",
        None,
        Value::map([("request_id", req.request_id.as_str().into()), ("acknowledgment", ack.clone())]),
    ).unwrap();
    let rec = &dom.instances[&inst].disclosures[0];
    assert_eq!(rec.permitted_facts, vec!["fact:report_missing".to_string(), "fact:witness_seen".to_string()]);
    assert_eq!(rec.perspective.as_deref(), Some("inspector"));
    assert_eq!(rec.ack_payload, ack);

    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.instances[&inst].disclosures, dom.instances[&inst].disclosures);
    restored.check_invariants().unwrap();
}
