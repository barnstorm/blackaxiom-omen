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
        (r#", "failure_policy": "substitute""#, ErrorCode::Unsupported),
    ] {
        let err = load::content_pack(&nexus::json::parse(&pack(extra, CAME)).unwrap()).unwrap_err();
        assert_eq!(err.code, code, "{extra}: {}", err.message);
    }
    let p = load::content_pack(&nexus::json::parse(&pack(r#", "failure_policy": {"kind": "resolve", "outcome": "t:nope"}"#, CAME)).unwrap()).unwrap();
    let report = OmenDomain::validate_content(&p);
    assert!(report.diagnostics.iter().any(|d| d.code == "UNKNOWN_REFERENCE" && d.message.contains("t:nope")), "{:?}", report.diagnostics);
}
