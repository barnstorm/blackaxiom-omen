//! The acceptance tests of spec 30, each asserted by a named test that goes through the domain's run-time path.
//! The invariants of spec 30.1 are in `tests/invariants.rs`.
//!
//! | AT | Test |
//! |---|---|
//! | AT-01 | `omen_acceptance::at01_valid_content_compiles_every_reference_and_its_manifest_hash_is_stable` |
//! | AT-02 | `omen_acceptance::at02_an_invalid_reference_names_its_source_definition_and_activation_is_refused` |
//! | AT-03 | `omen_acceptance::at03_every_three_valued_truth_table_combination_returns_the_kleene_value` |
//! | AT-04 | `omen_acceptance::at04_an_unknown_prerequisite_does_not_authorize_selection` |
//! | AT-05 | `omen_acceptance::at05_a_candidate_becomes_dormant_when_its_prerequisite_ceases_to_hold` |
//! | AT-06 | `routing_perf::indexed_routing_and_the_full_scan_give_the_same_selections_and_state_hash_on_a_randomized_fixture` |
//! | AT-07 | `consumption::at07_a_matched_event_is_processed_once_per_consumption_scope` |
//! | AT-08 | `omen_acceptance::at08_a_target_stays_blocked_until_the_required_source_outcome_commits` |
//! | AT-09 | `omen_acceptance::at09_concurrent_candidates_cannot_acquire_the_same_exclusion_key` |
//! | AT-10 | `loader::cardinality_and_distinctness_loaded_from_data_bind_a_bounded_distinct_set` |
//! | AT-11 | `loader::replacement_allowed_loaded_from_data_decides_whether_a_role_may_be_given_to_another` |
//! | AT-12 | `binding_search::at12_a_search_the_limit_cut_short_is_reported_as_incomplete_not_as_impossible` |
//! | AT-13 | `omen_acceptance::at13_identical_candidates_produce_identical_ranking_and_selection` |
//! | AT-14 | `omen_acceptance::at14_a_high_score_cannot_override_a_hard_prohibition` |
//! | AT-15 | `omen_acceptance::at15_deferred_work_resumes_without_duplicate_selection` |
//! | AT-16 | `omen_acceptance::at16_the_selected_or_the_terminal_count_enforces_the_repeat_limit_as_configured` |
//! | AT-17 | `omen_acceptance::at17_repeated_epochs_at_the_same_tick_do_not_replenish_capacity` |
//! | AT-18 | `omen_acceptance::at18_an_illegal_state_transition_is_rejected` |
//! | AT-19 | `outcomes::at19_ambiguous_matching_outcomes_suspend_resolution_and_commit_no_outcome` |
//! | AT-20 | `outcomes::at20_a_queued_acknowledgment_does_not_resolve_an_occurrence` |
//! | AT-21 | `omen_acceptance::at21_the_same_request_and_payload_produce_one_semantic_execution` |
//! | AT-22 | `omen_acceptance::at22_a_different_payload_under_the_same_id_is_rejected` |
//! | AT-23 | `omen_acceptance::at23_after_a_crash_after_dispatch_restore_reconciles_the_original_receipt_once` |
//! | AT-24 | `outcomes::at24_by_default_a_rejected_request_that_matches_no_outcome_fails_its_occurrence`, `outcomes::at24_a_retry_policy_asks_again_under_a_new_request_id_and_keeps_every_attempt`, `outcomes::at24_a_resolve_policy_commits_its_outcome_and_its_effects`, `outcomes::at24_suspend_and_invalidate_policies_end_or_hold_the_occurrence_as_they_say` |
//! | AT-25 | `node_lifecycle::a_timeout_loaded_from_data_expires_the_occurrence_at_its_deadline_and_releases_what_it_held` |
//! | AT-26 | `node_lifecycle::at26_at_the_deadline_tick_an_input_committed_before_the_epoch_wins_over_the_deadline` |
//! | AT-27 | `omen_acceptance::at27_a_required_open_obligation_prevents_graph_completion`, `obligation_suspension::a_suspended_obligation_holds_its_deadline_and_escalations_and_blocks_completion_until_resumed`, `milestones::a_graph_resolves_only_when_a_required_group_has_a_count_within_its_bounds` |
//! | AT-28 | `omen_acceptance::at28_each_escalation_threshold_adjusts_urgency_once` |
//! | AT-29 | `omen_acceptance::at29_an_authorized_non_fulfillment_permits_graph_completion` |
//! | AT-30 | `omen_acceptance::at30_a_world_fact_does_not_become_audience_knowledge_without_acknowledgment` |
//! | AT-31 | `confidentiality::at31_unauthorized_queries_and_traces_do_not_disclose_restricted_facts` |
//! | AT-32 | `omen_acceptance::at32_a_new_assertion_links_to_the_old_one_without_changing_history` |
//! | AT-33 | `history_gap::a_gap_stops_the_epoch_and_resumes_when_the_missing_event_arrives` |
//! | AT-34 | `cycles::at34_an_equivalent_zero_time_state_cycle_is_detected_and_its_chain_suspended` |
//! | AT-35 | `omen_acceptance::at35_the_validator_reports_a_provably_impossible_condition` |
//! | AT-36 | `omen_acceptance::at36_an_exhausted_reachability_search_reports_unknown_not_unreachable` |
//! | AT-37 | `omen_acceptance::at37_replay_matches_every_expected_semantic_hash` |
//! | AT-38 | `omen_acceptance::at38_analysis_changes_neither_live_state_nor_dispatches_live_work` |
//! | AT-39 | `restore::a_restored_domain_is_the_saved_one_and_its_next_epoch_is_the_originals`, `checkpoint_migration::the_checkpoints_the_format_1_engine_wrote_restore_through_the_declared_migration_with_the_state_that_engine_hashed` |
//! | AT-40 | `omen_acceptance::at40_an_incompatible_checkpoint_is_rejected_and_neither_checkpoint_nor_domain_changes`, `restore::a_checkpoint_from_another_pack_or_a_tampered_one_is_refused_and_nothing_changes`, `checkpoint_migration::a_checkpoint_of_a_format_no_migration_is_declared_for_is_refused_and_neither_it_nor_the_domain_changes` |
//! | AT-41 | `omen_acceptance::at41_queries_and_inspectors_change_no_state_and_no_budget` |
//! | AT-42 | `omen_acceptance::at42_one_instance_does_not_alter_another_except_through_a_declared_shared_key`, `edge_scope::an_effect_edge_acts_across_instances_only_when_it_declares_the_graph_scope`, `edge_scope::an_excludes_edge_with_the_graph_scope_is_one_key_for_all_the_instances_and_one_achievement_for_all` |
//! | AT-43 | `adapter_loop::at43_a_queued_command_and_its_correlated_final_result_follow_the_adapter_loop` |
//! | AT-44 | `omen_acceptance::at44_the_reference_scenario_completes_without_a_world_engine_or_a_host`, `alone::at_44_no_other_engine_in_cargo_tree` |
//! | AT-45 | `omen_acceptance::at45_limited_and_unlimited_execution_give_equal_semantic_results` |
//! | AT-46 | `omen_acceptance::at46_a_required_unsupported_capability_prevents_activation` |
//! | AT-47 | `restore::unread_world_events_after_a_save_are_processed_once_by_the_restored_domain` |
//! | AT-48 | `omen_acceptance::at48_an_observational_node_issues_no_world_changing_request` |

use nexus::{json, ErrorCode, Observer, Provider, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{
    load, scenario, CandidateStatus, ContentPack, DomainConfig, InstanceStatus, ObligationStatus, Occurrence, OccurrenceStatus, OmenDomain,
    ReachabilityClass, TriBool,
};
use std::collections::{BTreeMap, BTreeSet};

fn pack_of(graph: &str) -> ContentPack {
    load::content_pack(&json::parse(&format!("{{\"pack_id\": \"t:pack\", \"graphs\": {{\"t:g\": {graph}}}}}")).unwrap()).unwrap()
}

fn world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("w");
    for p in ["p:1", "p:2"] {
        w.add_entity(p, "person", true);
    }
    w
}

fn start_with(cfg: DomainConfig, graph: &str, w: &ReferenceNarrativeWorld) -> (OmenDomain, String) {
    let mut dom = OmenDomain::create_domain(cfg, pack_of(graph), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
    (dom, inst)
}

fn start(graph: &str, w: &ReferenceNarrativeWorld) -> (OmenDomain, String) {
    start_with(DomainConfig::new("d", "w", 1), graph, w)
}

fn occs<'a>(dom: &'a OmenDomain, inst: &str, node: &str) -> Vec<&'a Occurrence> {
    dom.instances[inst].occurrences.values().filter(|o| o.node_id == node).collect()
}

fn result(dom: &mut OmenDomain, cmd: &str, request: &str, status: &str) -> nexus::Result<nexus::Receipt> {
    dom.submit_input(cmd, "core:record_task_result", None, Value::map([("request_id", request.into()), ("status", status.into())]))
}

fn request_of(dom: &OmenDomain, inst: &str, node: &str) -> String {
    occs(dom, inst, node)[0].request_ids[0].clone()
}

const DONE: &str = r#"[{"id": "done", "when": {"op": "lit", "value": "true"}}]"#;
const CAME: &str = r#"[{"id": "came", "when": {"op": "request_result_is", "value": "completed"}}, {"id": "refused", "when": {"op": "request_result_is", "value": "failed"}}]"#;

fn ask(id: &str, extra: &str) -> String {
    format!(r#"{{"id": "{id}", "kind": "world_action" {extra}, "start_effects": [{{"type": "request_world_action", "action": "t:act"}}], "outcomes": {CAME}}}"#)
}

#[test]
fn at01_valid_content_compiles_every_reference_and_its_manifest_hash_is_stable() {
    let pack = scenario::inquiry_pack();
    let r1 = OmenDomain::validate_content(&pack);
    assert!(r1.valid, "{:?}", r1.diagnostics);
    assert!(r1.diagnostics.iter().all(|d| d.severity != "error"));
    assert_eq!(OmenDomain::validate_content(&pack.clone()).manifest_hash, r1.manifest_hash, "stable");
    let mut changed = pack.clone();
    changed.graphs.get_mut("example:inquiry").unwrap().nodes.values_mut().next().unwrap().priority += 1;
    assert_ne!(OmenDomain::validate_content(&changed).manifest_hash, r1.manifest_hash, "the hash is of the content");
}

#[test]
fn at02_an_invalid_reference_names_its_source_definition_and_activation_is_refused() {
    let pack = pack_of(&format!(r#"{{"nodes": [{{"id": "t:n", "roles": ["t:missing_role"], "outcomes": {DONE}}}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#));
    let report = OmenDomain::validate_content(&pack);
    assert!(!report.valid);
    let d = report.diagnostics.iter().find(|d| d.code == "UNKNOWN_REFERENCE").expect("an unknown reference");
    assert_eq!(d.definition_id, "t:n", "the source definition");
    assert!(d.message.contains("t:missing_role"), "{}", d.message);
    let err = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &world().capabilities()).err().expect("refused");
    assert_eq!(err.code, ErrorCode::InvalidSchema);
}

#[test]
fn at03_every_three_valued_truth_table_combination_returns_the_kleene_value() {
    use TriBool::{False as F, True as T, Unknown as U};
    // Kleene: and is the least of F < U < T, or the greatest, not swaps T and F.
    let rank = |v: TriBool| match v {
        F => 0,
        U => 1,
        T => 2,
    };
    for a in [T, F, U] {
        assert_eq!(a.not(), match a { T => F, F => T, U => U });
        for b in [T, F, U] {
            let and = if rank(a) <= rank(b) { a } else { b };
            let or = if rank(a) >= rank(b) { a } else { b };
            assert_eq!(TriBool::all([a, b]), and, "{a:?} and {b:?}");
            assert_eq!(TriBool::any([a, b]), or, "{a:?} or {b:?}");
        }
    }
    assert_eq!((TriBool::all([]), TriBool::any([])), (T, F));

    // And through a node's eligibility, with world facts that are true, false or absent (unknown).
    let status = |v: TriBool| match v {
        T => CandidateStatus::Eligible,
        F => CandidateStatus::Blocked,
        U => CandidateStatus::Unknown,
    };
    let fact = |k: &str| format!(r#"{{"op": "fact_equals", "key": "{k}", "value": true}}"#);
    for (op, expected) in [("all", true), ("any", false), ("not", false)] {
        for a in [T, F, U] {
            for b in [T, F, U] {
                if op == "not" && b != T {
                    continue;
                }
                let cond = if op == "not" { format!(r#"{{"op": "not", "arg": {}}}"#, fact("a")) } else { format!(r#"{{"op": "{op}", "args": [{}, {}]}}"#, fact("a"), fact("b")) };
                let mut w = world();
                for (k, v) in [("a", a), ("b", b)] {
                    if v != U {
                        w.set_fact(k, (v == T).into());
                    }
                }
                let (dom, inst) = start(&format!(r#"{{"nodes": [{{"id": "t:n", "eligibility": {cond}, "outcomes": {DONE}}}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#), &w);
                let want = match op {
                    "not" => a.not(),
                    _ if expected => TriBool::all([a, b]),
                    _ => TriBool::any([a, b]),
                };
                assert_eq!(dom.explain_candidate(&inst, "t:n", &w).unwrap().status, status(want), "{op}({a:?}, {b:?})");
            }
        }
    }
}

const DOOR: &str = r#"{"nodes": [{"id": "t:enter", "eligibility": {"op": "fact_equals", "key": "door_open", "value": true}, "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}],
                     "completion_condition": {"op": "lit", "value": "false"}}"#;

#[test]
fn at04_an_unknown_prerequisite_does_not_authorize_selection() {
    let w = world();
    let (mut dom, inst) = start(DOOR, &w);
    let e = dom.explain_candidate(&inst, "t:enter", &w).unwrap();
    assert_eq!(e.status, CandidateStatus::Unknown);
    assert_eq!(e.eval.value, TriBool::Unknown);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 0);
    assert!(r.deferred.iter().any(|(_, n, _)| n == "t:enter"), "{:?}", r.deferred);
}

#[test]
fn at05_a_candidate_becomes_dormant_when_its_prerequisite_ceases_to_hold() {
    // The door opens while a key the candidate needs is held; it closes before the key is free.
    let graph = format!(
        r#"{{"nodes": [{}, {{"id": "t:enter", "exclusion_keys": ["t:k"], "eligibility": {{"op": "fact_equals", "key": "door_open", "value": true}}, "outcomes": {DONE}}}],
            "completion_condition": {{"op": "lit", "value": "false"}}}}"#,
        ask("t:hold", r#", "priority": 99, "exclusion_keys": ["t:k"]"#)
    );
    let mut w = world();
    w.set_fact("door_open", true.into());
    let (mut dom, inst) = start(&graph, &w);
    dom.process_epoch(&w, 10).unwrap();
    assert!(occs(&dom, &inst, "t:enter").is_empty());
    assert_eq!(dom.explain_candidate(&inst, "t:enter", &w).unwrap().status, CandidateStatus::Deferred, "a candidate, waiting for the key");
    w.set_fact("door_open", false.into());
    let req = request_of(&dom, &inst, "t:hold");
    result(&mut dom, "cmd:r", &req, "completed").unwrap();
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert!(occs(&dom, &inst, "t:enter").is_empty(), "dormant: no longer a candidate");
    assert_eq!(dom.explain_candidate(&inst, "t:enter", &w).unwrap().status, CandidateStatus::Blocked);
    w.set_fact("door_open", true.into());
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occs(&dom, &inst, "t:enter").len(), 1, "and a candidate again when it holds");
}

#[test]
fn at08_a_target_stays_blocked_until_the_required_source_outcome_commits() {
    let graph = format!(
        r#"{{"nodes": [{}, {{"id": "t:after", "outcomes": {DONE}}}],
            "edges": [{{"id": "t:e", "source": "t:fetch", "target": "t:after", "kind": "requires", "source_outcome": "came"}}],
            "completion_condition": {{"op": "lit", "value": "false"}}}}"#,
        ask("t:fetch", "")
    );
    for (answer, unblocked) in [("failed", false), ("completed", true)] {
        let w = world();
        let (mut dom, inst) = start(&graph, &w);
        dom.process_epoch(&w, 10).unwrap();
        // The source is in flight: the target is blocked by its gate.
        let e = dom.explain_candidate(&inst, "t:after", &w).unwrap();
        assert_eq!(e.status, CandidateStatus::Blocked);
        assert!(e.reason.contains("DEPENDENCY_BLOCKED"), "{}", e.reason);
        let req = request_of(&dom, &inst, "t:fetch");
        result(&mut dom, "cmd:r", &req, answer).unwrap();
        dom.process_epoch(&w, 10).unwrap();
        assert_eq!(occs(&dom, &inst, "t:after").len(), unblocked as usize, "after the source's {answer} result");
    }
}

#[test]
fn at09_concurrent_candidates_cannot_acquire_the_same_exclusion_key() {
    let graph = format!(
        r#"{{"nodes": [{}, {}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#,
        ask("t:a", r#", "exclusion_keys": ["t:k"]"#),
        ask("t:b", r#", "exclusion_keys": ["t:k"]"#)
    );
    let w = world();
    let (mut dom, inst) = start(&graph, &w);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 1);
    let (a, b) = (occs(&dom, &inst, "t:a").len(), occs(&dom, &inst, "t:b").len());
    assert_eq!(a + b, 1, "one of the two holds the key");
    let (holder, waiter) = if a == 1 { ("t:a", "t:b") } else { ("t:b", "t:a") };
    assert_eq!(dom.reservations["t:k"], occs(&dom, &inst, holder)[0].occurrence_id);
    assert!(r.deferred.iter().any(|(_, n, why)| n == waiter && why == "EXCLUSION_RESERVED"), "{:?}", r.deferred);
    let req = request_of(&dom, &inst, holder);
    result(&mut dom, "cmd:r", &req, "completed").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.reservations["t:k"], occs(&dom, &inst, waiter)[0].occurrence_id, "released, then taken by the other");
}

#[test]
fn at13_identical_candidates_produce_identical_ranking_and_selection() {
    // Three equal candidates for one key: the tie is broken the same way every time.
    let graph = format!(
        r#"{{"nodes": [{}, {}, {}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#,
        ask("t:c", r#", "exclusion_keys": ["t:k"]"#),
        ask("t:a", r#", "exclusion_keys": ["t:k"]"#),
        ask("t:b", r#", "exclusion_keys": ["t:k"]"#)
    );
    let run = || {
        let w = world();
        let (mut dom, inst) = start(&graph, &w);
        dom.process_epoch(&w, 10).unwrap();
        let occ = dom.instances[&inst].occurrences.values().next().unwrap().clone();
        let trace = dom.explain_selection(&occ.occurrence_id).unwrap().clone();
        (occ.node_id, trace.ranking, dom.state_hash())
    };
    let (n1, rank1, h1) = run();
    let (n2, rank2, h2) = run();
    assert_eq!((&n1, &rank1, &h1), (&n2, &rank2, &h2));
    assert_eq!(rank1.len(), 3);
    assert_eq!(n1, "t:a", "the canonical tie-break: node id order");
}

#[test]
fn at14_a_high_score_cannot_override_a_hard_prohibition() {
    let graph = |constraint: &str| {
        format!(
            r#"{{"nodes": [{{"id": "t:loud", "priority": 999, "outcomes": {DONE}}}, {{"id": "t:quiet", "priority": 1, "outcomes": {DONE}}}],
                "constraints": [{constraint}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#
        )
    };
    let w = world();
    let (mut dom, inst) = start(&graph(r#"{"id": "t:never", "target_node": "t:loud", "hard": true, "reason_code": "HARD_PROHIBITED"}"#), &w);
    let e = dom.explain_candidate(&inst, "t:loud", &w).unwrap();
    assert_eq!(e.status, CandidateStatus::Blocked);
    assert!(e.reason.contains("HARD_PROHIBITED"), "{}", e.reason);
    dom.process_epoch(&w, 10).unwrap();
    assert!(occs(&dom, &inst, "t:loud").is_empty(), "priority 999 does not lift the prohibition");
    assert_eq!(occs(&dom, &inst, "t:quiet").len(), 1);

    // A soft constraint only costs score.
    let (mut soft, inst) = start(&graph(r#"{"id": "t:frowned_on", "target_node": "t:loud", "hard": false, "soft_penalty": 100}"#), &w);
    let (mut free, inst2) = start(&graph(r#"{"id": "t:other", "target_node": "t:quiet", "hard": false, "soft_penalty": 0}"#), &w);
    soft.process_epoch(&w, 10).unwrap();
    free.process_epoch(&w, 10).unwrap();
    let score = |d: &OmenDomain, i: &str| d.explain_selection(&occs(d, i, "t:loud")[0].occurrence_id).unwrap().score;
    assert_eq!(score(&free, &inst2) - score(&soft, &inst), 100);
}

#[test]
fn at15_deferred_work_resumes_without_duplicate_selection() {
    let graph = format!(
        r#"{{"nodes": [{{"id": "t:a", "outcomes": {DONE}}}, {{"id": "t:b", "outcomes": {DONE}}}, {{"id": "t:c", "outcomes": {DONE}}}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#
    );
    let w = world();
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.max_occurrences_per_epoch = 1;
    let (mut dom, inst) = start_with(cfg, &graph, &w);
    let first = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(first.occurrences_selected, 1);
    assert_eq!(first.deferred.iter().filter(|(_, _, why)| why == "WORK_LIMIT_REACHED").count(), 2, "{:?}", first.deferred);
    for _ in 0..3 {
        dom.process_epoch(&w, 10).unwrap();
    }
    for n in ["t:a", "t:b", "t:c"] {
        assert_eq!(occs(&dom, &inst, n).len(), 1, "{n} once, no more");
    }
}

#[test]
fn at16_the_selected_or_the_terminal_count_enforces_the_repeat_limit_as_configured() {
    let graph = format!(
        r#"{{"nodes": [{}, {}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#,
        ask("t:by_selection", r#", "repeat": {"max_count": 2, "cooldown_ticks": 1, "count_on_select": true}"#),
        ask("t:by_outcome", r#", "repeat": {"max_count": 2, "cooldown_ticks": 1, "count_on_select": false}"#)
    );
    let mut w = world();
    let (mut dom, inst) = start(&graph, &w);
    for _ in 0..3 {
        dom.process_epoch(&w, 10).unwrap();
        w.advance_tick(1);
    }
    // Two of each are in flight; neither may have a third at once.
    assert_eq!((occs(&dom, &inst, "t:by_selection").len(), occs(&dom, &inst, "t:by_outcome").len()), (2, 2));
    // One of each finishes. Two selections spend the first node's count; the second has one outcome of its two.
    for n in ["t:by_selection", "t:by_outcome"] {
        let req = request_of(&dom, &inst, n);
        result(&mut dom, &format!("cmd:{n}"), &req, "completed").unwrap();
    }
    dom.process_epoch(&w, 10).unwrap();
    let i = &dom.instances[&inst];
    assert_eq!(occs(&dom, &inst, "t:by_selection").len(), 2, "selected twice: exhausted");
    assert_eq!(occs(&dom, &inst, "t:by_outcome").len(), 3, "one outcome of two: room for another attempt");
    assert_eq!((i.node_selected_counts["t:by_outcome"], i.node_terminal_counts["t:by_outcome"]), (3, 1), "counted separately");
}

#[test]
fn at17_repeated_epochs_at_the_same_tick_do_not_replenish_capacity() {
    let graph = format!(r#"{{"nodes": [{{"id": "t:n", "repeat": {{"max_count": 5, "cooldown_ticks": 2}}, "outcomes": {DONE}}}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#);
    let mut w = world();
    let (mut dom, inst) = start(&graph, &w);
    for _ in 0..4 {
        dom.process_epoch(&w, 10).unwrap();
    }
    assert_eq!(occs(&dom, &inst, "t:n").len(), 1);
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occs(&dom, &inst, "t:n").len(), 1, "the cooldown has a tick to run");
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occs(&dom, &inst, "t:n").len(), 2);
}

#[test]
fn at18_an_illegal_state_transition_is_rejected() {
    let w = world();
    let (mut dom, inst) = start(&format!(r#"{{"nodes": [{{"id": "t:n", "outcomes": {DONE}}}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#), &w);
    dom.process_epoch(&w, 10).unwrap();
    let before = dom.state_hash();
    // Resuming a running instance.
    let err = dom.submit_input("cmd:resume", "core:resume_instance", None, Value::map([("instance_id", inst.as_str().into())])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidTransition);
    assert_eq!(dom.state_hash(), before);
    // A terminal occurrence does not reopen.
    let mut occ = occs(&dom, &inst, "t:n")[0].clone();
    assert_eq!(occ.status, OccurrenceStatus::Resolved);
    for next in [OccurrenceStatus::Active, OccurrenceStatus::Suspended, OccurrenceStatus::Selected] {
        assert_eq!(occ.transition(next).unwrap_err().code, ErrorCode::InvalidTransition);
    }
}

#[test]
fn at21_the_same_request_and_payload_produce_one_semantic_execution() {
    let graph = format!(
        r#"{{"nodes": [{}, {{"id": "t:tell", "kind": "disclose", "start_effects": [{{"type": "request_disclosure", "audience": "a:all", "content": "t:news"}}], "outcomes": [{{"id": "told", "when": {{"op": "request_result_is", "value": "completed"}}}}]}}],
            "completion_condition": {{"op": "lit", "value": "false"}}}}"#,
        ask("t:fetch", "")
    );
    let w = world();
    let (mut dom, inst) = start(&graph, &w);
    // The same start command twice is one instance.
    assert_eq!(dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap(), inst);
    assert_eq!(dom.instances.len(), 1);
    dom.process_epoch(&w, 10).unwrap();
    let req = request_of(&dom, &inst, "t:fetch");
    let first = result(&mut dom, "cmd:r", &req, "completed").unwrap();
    let after = dom.state_hash();
    // The same input again: the same receipt and nothing changes.
    assert_eq!(result(&mut dom, "cmd:r", &req, "completed").unwrap(), first);
    assert_eq!(dom.state_hash(), after);
    // The same result for the same request under another operation id: recorded as late, executed once.
    result(&mut dom, "cmd:r_again", &req, "completed").unwrap();
    assert_eq!(occs(&dom, &inst, "t:fetch")[0].outcome_id.as_deref(), Some("came"));
    assert_eq!(dom.journal.iter().filter(|e| e.event_type == "node.resolved").count(), 1);
    // A disclosure acknowledged twice is one disclosure.
    let tell = request_of(&dom, &inst, "t:tell");
    for cmd in ["cmd:ack", "cmd:ack_again"] {
        dom.submit_input(cmd, "core:acknowledge_disclosure", None, Value::map([("request_id", tell.as_str().into())])).unwrap();
    }
    assert_eq!(dom.instances[&inst].disclosures.len(), 1);
    assert_eq!(dom.journal.iter().filter(|e| e.event_type == "disclosure.acknowledged").count(), 1);
}

#[test]
fn at22_a_different_payload_under_the_same_id_is_rejected() {
    let w = world();
    let (mut dom, inst) = start(&format!(r#"{{"nodes": [{}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#, ask("t:fetch", "")), &w);
    dom.process_epoch(&w, 10).unwrap();
    let req = request_of(&dom, &inst, "t:fetch");
    result(&mut dom, "cmd:r", &req, "completed").unwrap();
    let before = dom.state_hash();
    assert_eq!(result(&mut dom, "cmd:r", &req, "failed").unwrap_err().code, ErrorCode::DuplicateConflict);
    assert_eq!(dom.instantiate_graph("t:g", BTreeMap::from([("x".to_string(), Value::from(1))]), "cmd:start").unwrap_err().code, ErrorCode::DuplicateConflict);
    assert_eq!(dom.state_hash(), before, "rejected without a change");
}

#[test]
fn at23_after_a_crash_after_dispatch_restore_reconciles_the_original_receipt_once() {
    let graph = format!(r#"{{"nodes": [{}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#, ask("t:fetch", ""));
    let w = world();
    let (mut live, inst) = start(&graph, &w);
    live.process_epoch(&w, 10).unwrap();
    // The request is committed before it is dispatched, and the save is taken then.
    let saved = live.export_checkpoint();
    let sent = live.read_pending_requests(Some("world"));
    assert_eq!(sent.len(), 1);
    // The world executes it and answers; the domain that dispatched it crashes before the answer is recorded.
    let receipt = Value::map([("request_id", sent[0].request_id.as_str().into()), ("status", "completed".into())]);
    let mut reference = live.counterfactual_branch();
    reference.restore_checkpoint(&saved).unwrap();
    reference.submit_input("w:result", "core:record_task_result", None, receipt.clone()).unwrap();
    drop(live);

    let mut restored = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack_of(&graph), &w.capabilities()).unwrap();
    restored.restore_checkpoint(&saved).unwrap();
    // After restore the request is outstanding under the same id and payload, so a resend is the same command for an
    // idempotent receiver and not a second action; the original receipt is reconciled under it.
    let pending = restored.read_pending_requests(Some("world"));
    assert_eq!((pending[0].request_id.as_str(), pending[0].payload_hash.as_str()), (sent[0].request_id.as_str(), sent[0].payload_hash.as_str()));
    restored.submit_input("w:result", "core:record_task_result", None, receipt.clone()).unwrap();
    assert_eq!(restored.state_hash(), reference.state_hash(), "the state a run without the crash has");
    assert_eq!(occs(&restored, &inst, "t:fetch").len(), 1, "no duplicate occurrence");
    assert!(restored.read_pending_requests(Some("world")).is_empty(), "nothing left to send again");
    restored.submit_input("w:result", "core:record_task_result", None, receipt).unwrap();
    assert_eq!(restored.state_hash(), reference.state_hash(), "the receipt delivered twice is executed once");
}

const DUTY: &str = r#"{"nodes": [{"id": "t:start", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}],
    "obligations": [{"id": "t:duty", "open_on": "t:start", "permitted_dispositions": ["kept", "excused"]}],
    "completion_condition": {"op": "outcome_is", "node": "t:start", "outcome": "done"}}"#;

#[test]
fn at27_a_required_open_obligation_prevents_graph_completion() {
    let mut w = world();
    let (mut dom, inst) = start(DUTY, &w);
    for _ in 0..3 {
        dom.process_epoch(&w, 10).unwrap();
        w.advance_tick(1);
    }
    let i = &dom.instances[&inst];
    assert_eq!(i.obligations.values().next().unwrap().status, ObligationStatus::Open);
    assert_eq!(i.status, InstanceStatus::Running, "the completion condition holds, the obligation does not let it complete");
}

#[test]
fn at28_each_escalation_threshold_adjusts_urgency_once() {
    let graph = r#"{"nodes": [{"id": "t:start", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
                              {"id": "t:press", "eligibility": {"op": "fact_equals", "key": "t:never_set", "value": true}}],
        "obligations": [{"id": "t:duty", "open_on": "t:start", "permitted_dispositions": ["kept"], "deadline_ticks": 50,
            "escalation": [{"id": "t:remind", "after_ticks": 2, "urgency_delta": 5, "target_node": "t:press"},
                           {"id": "t:insist", "after_ticks": 4, "urgency_delta": 7, "target_node": "t:press"}]}],
        "completion_condition": {"op": "lit", "value": "false"}}"#;
    let mut w = world();
    let (mut dom, inst) = start(graph, &w);
    for _ in 0..8 {
        dom.process_epoch(&w, 10).unwrap();
        dom.process_epoch(&w, 10).unwrap();
        w.advance_tick(1);
    }
    assert_eq!(dom.instances[&inst].urgency_adjustments.get("t:press"), Some(&12));
    let steps: Vec<Value> = dom.journal.iter().filter(|e| e.event_type == "obligation.escalated").map(|e| e.payload.get("step").cloned().unwrap()).collect();
    assert_eq!(steps, vec![Value::from("t:remind"), Value::from("t:insist")]);
}

#[test]
fn at29_an_authorized_non_fulfillment_permits_graph_completion() {
    let mut w = world();
    let (mut dom, inst) = start(DUTY, &w);
    dom.process_epoch(&w, 10).unwrap();
    dom.submit_input(
        "cmd:excuse",
        "core:dispose_obligation",
        None,
        Value::map([("instance_id", inst.as_str().into()), ("obligation_def_id", "t:duty".into()), ("disposition", "excused".into()), ("status", "waived".into())]),
    )
    .unwrap();
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    let i = &dom.instances[&inst];
    assert_eq!(i.obligations.values().next().unwrap().status, ObligationStatus::Waived);
    assert_eq!(i.status, InstanceStatus::Resolved);
}

#[test]
fn at30_a_world_fact_does_not_become_audience_knowledge_without_acknowledgment() {
    let graph = r#"{"nodes": [
        {"id": "t:tell", "kind": "disclose", "start_effects": [{"type": "request_disclosure", "audience": "a:players", "content": "t:the_will"}],
         "outcomes": [{"id": "told", "when": {"op": "request_result_is", "value": "completed"}}]},
        {"id": "t:react", "eligibility": {"op": "disclosed", "audience": "a:players", "content": "t:the_will"}, "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}],
        "completion_condition": {"op": "lit", "value": "false"}}"#;
    let mut w = world();
    w.set_fact("t:the_will", "exists".into());
    let (mut dom, inst) = start(graph, &w);
    dom.process_epoch(&w, 10).unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert!(dom.instances[&inst].disclosures.is_empty());
    assert!(occs(&dom, &inst, "t:react").is_empty(), "the world has the fact; the audience does not");
    let tell = request_of(&dom, &inst, "t:tell");
    dom.submit_input("cmd:ack", "core:acknowledge_disclosure", None, Value::map([("request_id", tell.as_str().into())])).unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].disclosures.len(), 1);
    assert_eq!(occs(&dom, &inst, "t:react").len(), 1);
}

#[test]
fn at32_a_new_assertion_links_to_the_old_one_without_changing_history() {
    let graph = r#"{"nodes": [
        {"id": "t:accuse", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "establish_assertion", "proposition": "t:the_butler_did_it"}]}]},
        {"id": "t:reveal", "eligibility": {"op": "fact_equals", "key": "confession", "value": true},
         "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "supersede_assertion", "old": "t:the_butler_did_it", "new": "t:the_cook_did_it"}]}]}],
        "completion_condition": {"op": "lit", "value": "false"}}"#;
    let mut w = world();
    let (mut dom, inst) = start(graph, &w);
    dom.process_epoch(&w, 10).unwrap();
    let history = dom.journal.clone();
    let old = dom.instances[&inst].assertions.values().next().unwrap().clone();
    w.set_fact("confession", true.into());
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    let a = &dom.instances[&inst].assertions;
    assert_eq!(a.len(), 2, "the old assertion is kept");
    let new = a.values().find(|x| x.proposition == "t:the_cook_did_it").unwrap();
    assert_eq!(new.supersedes.as_deref(), Some(old.assertion_id.as_str()));
    let kept = &a[&old.assertion_id];
    assert_eq!((kept.proposition.as_str(), kept.active), ("t:the_butler_did_it", false));
    assert_eq!(dom.journal[..history.len()], history[..], "history is appended to, not rewritten");
    // Spec 18 (tw 545): assertions carry creation_event_id, supporting_refs, and Belief vs VerifiedWorldFact kind.
    let g2 = r#"{"nodes": [
        {"id": "t:rumor", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "effects": [
            {"type": "establish_assertion", "proposition": "t:suspect_fled", "perspective": "witness", "kind": "belief", "supporting_refs": ["pwse:w:event:1"]}
        ]}]},
        {"id": "t:verify", "eligibility": {"op": "fact_equals", "key": "verified", "value": true},
         "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "effects": [
            {"type": "supersede_assertion", "old": "t:suspect_fled", "new": "t:suspect_arrested", "perspective": "court", "kind": "verified_world_fact", "supporting_refs": ["pwse:w:event:2", "cng:ref:warrant"]}
        ]}]}
    ], "completion_condition": {"op": "lit", "value": "false"}}"#;
    let mut w2 = world();
    let (mut dom2, inst2) = start(g2, &w2);
    dom2.process_epoch(&w2, 10).unwrap();
    let a1 = dom2.instances[&inst2].assertions.values().next().unwrap().clone();
    assert_eq!(a1.kind, omen::AssertionKind::Belief);
    assert_eq!(a1.supporting_refs, vec!["pwse:w:event:1".to_string()]);
    assert!(a1.creation_event_id.as_deref().is_some_and(|id| dom2.journal.iter().any(|e| e.event_id == id && e.event_type == "assertion.established")));
    w2.set_fact("verified", true.into());
    w2.advance_tick(1);
    dom2.process_epoch(&w2, 10).unwrap();
    let a2 = dom2.instances[&inst2].assertions.values().find(|x| x.proposition == "t:suspect_arrested").unwrap().clone();
    assert_eq!(a2.kind, omen::AssertionKind::VerifiedWorldFact);
    assert_eq!(a2.supporting_refs, vec!["pwse:w:event:2".to_string(), "cng:ref:warrant".to_string()]);
    assert_eq!(a2.supersedes.as_deref(), Some(a1.assertion_id.as_str()));
    assert!(a2.creation_event_id.as_deref().is_some_and(|id| dom2.journal.iter().any(|e| e.event_id == id && e.event_type == "assertion.reinterpreted")));
    // Survives save/restore with identical fields.
    let cp = dom2.export_checkpoint();
    let mut restored = OmenDomain::create_domain(dom2.cfg.clone(), dom2.content.clone(), &w2.capabilities()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(restored.instances[&inst2].assertions, dom2.instances[&inst2].assertions);
}

#[test]
fn at35_the_validator_reports_a_provably_impossible_condition() {
    let p = r#"{"op": "fact_equals", "key": "k", "value": true}"#;
    let pack = pack_of(&format!(r#"{{"nodes": [{{"id": "t:never", "eligibility": {{"op": "all", "args": [{p}, {{"op": "not", "arg": {p}}}]}}, "outcomes": {DONE}}}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#));
    let report = OmenDomain::validate_content(&pack);
    let d = report.diagnostics.iter().find(|d| d.code == "STATIC_CONTRADICTION").expect("reported");
    assert_eq!(d.definition_id, "t:never");
}

#[test]
fn at36_an_exhausted_reachability_search_reports_unknown_not_unreachable() {
    let pack = scenario::inquiry_pack();
    let graph = &pack.graphs["example:inquiry"];
    assert_eq!(OmenDomain::analyze_reachability(graph, "example:close_inquiry", 1000).classification, ReachabilityClass::WitnessedReachable);
    let cut_short = OmenDomain::analyze_reachability(graph, "example:reveal_report", 1);
    assert_eq!(cut_short.classification, ReachabilityClass::Unknown);
    assert_ne!(cut_short.classification, ReachabilityClass::StructurallyUnreachable);
}

/// One step of a fixed script of inputs and epochs; the state hash after it.
fn step(dom: &mut OmenDomain, w: &mut ReferenceNarrativeWorld, inst: &str, n: usize) -> String {
    match n {
        0 | 2 | 4 => {
            dom.process_epoch(w, 10).unwrap();
        }
        1 => {
            let req = request_of(dom, inst, "t:fetch");
            result(dom, "cmd:r1", &req, "completed").unwrap();
            w.advance_tick(1);
        }
        3 => {
            dom.submit_input("cmd:swap", "core:replace_binding", None, Value::map([("instance_id", inst.into()), ("role_id", "t:helper".into()), ("entity_id", "p:2".into())])).unwrap();
            w.advance_tick(1);
        }
        _ => {
            dom.submit_input("cmd:keep", "core:dispose_obligation", None, Value::map([("instance_id", inst.into()), ("obligation_def_id", "t:duty".into()), ("disposition", "kept".into()), ("status", "fulfilled".into())])).unwrap();
        }
    }
    dom.state_hash()
}

const REPLAYED: &str = r#"{"roles": [{"id": "t:helper", "entity_type": "person", "mode": "dynamic"}],
    "nodes": [{"id": "t:fetch", "kind": "world_action", "roles": ["t:helper"], "start_effects": [{"type": "request_world_action", "action": "t:act", "actor": "t:helper"}],
               "outcomes": [{"id": "came", "when": {"op": "request_result_is", "value": "completed"}, "effects": [{"type": "establish_assertion", "proposition": "t:water"}]}]},
              {"id": "t:thank", "eligibility": {"op": "outcome_is", "node": "t:fetch", "outcome": "came"}, "roles": ["t:helper"], "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}],
    "obligations": [{"id": "t:duty", "open_on": "t:fetch", "permitted_dispositions": ["kept"]}],
    "completion_condition": {"op": "outcome_is", "node": "t:thank", "outcome": "done"}}"#;

#[test]
fn at37_replay_matches_every_expected_semantic_hash() {
    let run = || {
        let mut w = world();
        let (mut dom, inst) = start(REPLAYED, &w);
        (0..6).map(|n| step(&mut dom, &mut w, &inst, n)).collect::<Vec<_>>()
    };
    let expected = run();
    assert_eq!(run(), expected, "a replay of the same inputs has every hash");
    assert_eq!(expected.iter().collect::<BTreeSet<_>>().len(), expected.len(), "each step changed the state");

    // A replay from a checkpoint taken after the third step reaches the rest of the hashes.
    let mut w = world();
    let (mut dom, inst) = start(REPLAYED, &w);
    for n in 0..3 {
        step(&mut dom, &mut w, &inst, n);
    }
    let cp = dom.export_checkpoint();
    drop(dom);
    let mut resumed = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack_of(REPLAYED), &w.capabilities()).unwrap();
    resumed.restore_checkpoint(&cp).unwrap();
    assert_eq!(resumed.state_hash(), expected[2]);
    let tail: Vec<String> = (3..6).map(|n| step(&mut resumed, &mut w, &inst, n)).collect();
    assert_eq!(tail, expected[3..].to_vec());
}

#[test]
fn at38_analysis_changes_neither_live_state_nor_dispatches_live_work() {
    let graph = format!(r#"{{"nodes": [{}, {}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#, ask("t:first", ""), ask("t:later", r#", "eligibility": {"op": "tick_at_least", "tick": 1}"#));
    let mut w = world();
    let (mut dom, inst) = start(&graph, &w);
    dom.process_epoch(&w, 10).unwrap();
    let live_hash = dom.state_hash();
    let live_pending = dom.read_pending_requests(None);
    let mut branch = dom.counterfactual_branch();
    w.advance_tick(1);
    branch.process_epoch(&w, 10).unwrap();
    let req = request_of(&branch, &inst, "t:first");
    result(&mut branch, "cf:r", &req, "completed").unwrap();
    assert_eq!(occs(&branch, &inst, "t:later").len(), 1, "the branch ran on");
    assert!(occs(&branch, &inst, "t:later")[0].request_ids.is_empty(), "and asked the world for nothing");
    assert_eq!(branch.read_pending_requests(Some("world")).len(), 0, "the live request is not the branch's to send");
    assert_eq!(dom.state_hash(), live_hash, "live state untouched");
    assert_eq!(dom.read_pending_requests(None), live_pending);
}

#[test]
fn at40_an_incompatible_checkpoint_is_rejected_and_neither_checkpoint_nor_domain_changes() {
    let w = world();
    let (mut dom, _) = start(&format!(r#"{{"nodes": [{}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#, ask("t:fetch", "")), &w);
    dom.process_epoch(&w, 10).unwrap();
    let cp = dom.export_checkpoint();
    let copy = cp.clone();
    let other_world = ReferenceNarrativeWorld::new("elsewhere");
    assert_eq!(dom.validate_checkpoint_compatibility(&cp, &other_world).unwrap_err().code, ErrorCode::IncompatibleVersion);
    let (mut other, _) = start(&format!(r#"{{"nodes": [{{"id": "t:else", "outcomes": {DONE}}}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#), &w);
    let other_hash = other.state_hash();
    assert!(other.restore_checkpoint(&cp).is_err(), "another pack's checkpoint");
    assert_eq!(other.state_hash(), other_hash);
    assert_eq!(cp, copy, "the source checkpoint is not modified");
}

#[test]
fn at41_queries_and_inspectors_change_no_state_and_no_budget() {
    let w = world();
    let (mut dom, inst) = start(REPLAYED, &w);
    dom.process_epoch(&w, 10).unwrap();
    let (hash, work, frontier) = (dom.state_hash(), dom.last_epoch_work(), Provider::get_frontier(&dom, "omen").unwrap());
    let occ = occs(&dom, &inst, "t:fetch")[0].occurrence_id.clone();
    let everyone = Observer::unrestricted("inspector");
    let _ = dom.explain_candidate(&inst, "t:thank", &w).unwrap();
    let _ = dom.explain_candidate_as(&inst, "t:thank", &w, &Observer::scoped("player", &[])).unwrap();
    let _ = dom.explain_selection(&occ).unwrap();
    let _ = dom.read_history(0, 100, &everyone).unwrap();
    let _ = dom.read_pending_requests(None);
    let _ = dom.query_at(None, &Value::map([]), &everyone).unwrap();
    let _ = dom.observer_view(&Observer::scoped("player", &[]));
    let _ = OmenDomain::analyze_reachability(&dom.content.graphs["t:g"], "t:thank", 100);
    let _ = dom.validate_checkpoint_compatibility(&dom.export_checkpoint(), &w);
    dom.check_invariants().unwrap();
    assert_eq!(dom.state_hash(), hash);
    assert_eq!(dom.last_epoch_work(), work, "no budget spent");
    assert_eq!(Provider::get_frontier(&dom, "omen").unwrap(), frontier);
}

#[test]
fn at42_one_instance_does_not_alter_another_except_through_a_declared_shared_key() {
    let graph = format!(
        r#"{{"roles": [{{"id": "t:helper", "entity_type": "person", "mode": "dynamic"}}],
            "nodes": [{{"id": "t:start", "roles": ["t:helper"], "outcomes": {DONE}}}, {}],
            "obligations": [{{"id": "t:duty", "open_on": "t:start", "permitted_dispositions": ["kept"]}}],
            "completion_condition": {{"op": "lit", "value": "false"}}}}"#,
        ask("t:use_the_well", r#", "exclusion_keys": ["t:the_well"]"#)
    );
    let mut w = world();
    let (mut dom, a) = start(&graph, &w);
    let b = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:b").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    // The well is one key for the domain: one instance has it, the other waits (the declared shared scope).
    let users: Vec<&str> = [&a, &b].iter().filter(|i| !occs(&dom, i, "t:use_the_well").is_empty()).map(|i| i.as_str()).collect();
    assert_eq!(users.len(), 1);
    let other = if users[0] == a { b.clone() } else { a.clone() };
    let before = dom.instances[&other].to_value();
    // Everything else done to the first leaves the second as it was.
    let first = users[0].to_string();
    let inputs = [
        ("cmd:keep", "core:dispose_obligation", Value::map([("instance_id", first.as_str().into()), ("obligation_def_id", "t:duty".into()), ("disposition", "kept".into()), ("status", "fulfilled".into())])),
        ("cmd:swap", "core:replace_binding", Value::map([("instance_id", first.as_str().into()), ("role_id", "t:helper".into()), ("entity_id", "p:2".into())])),
        ("cmd:pause", "core:suspend_instance", Value::map([("instance_id", first.as_str().into())])),
    ];
    for (cmd, t, p) in inputs {
        dom.submit_input(cmd, t, None, p).unwrap();
    }
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&other].to_value(), before);
}

#[test]
fn at44_the_reference_scenario_completes_without_a_world_engine_or_a_host() {
    let p1 = scenario::run_path_cooperation().unwrap();
    let p2 = scenario::run_path_substitute_witness().unwrap();
    let p3 = scenario::run_path_deadline_impossible().unwrap();
    assert_eq!(p1.get("outcome"), Some(&Value::from("explained")));
    assert_eq!(p2.get("witness"), Some(&Value::from("person:w2")));
    assert_eq!(p3.get("outcome"), Some(&Value::from("impossible")));
}

const BUSY: &str = r#"{"nodes": [
    {"id": "t:a", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "set_gate", "gate": "t:ready"}]}]},
    {"id": "t:b", "eligibility": {"op": "gate_active", "gate_id": "t:ready"}, "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "establish_assertion", "proposition": "t:b_was_here"}]}]},
    {"id": "t:c", "kind": "world_action", "exclusion_keys": ["t:k"], "start_effects": [{"type": "request_world_action", "action": "t:act"}], "outcomes": [{"id": "came", "when": {"op": "request_result_is", "value": "completed"}}]},
    {"id": "t:d", "kind": "world_action", "exclusion_keys": ["t:k"], "start_effects": [{"type": "request_world_action", "action": "t:act"}], "outcomes": [{"id": "came", "when": {"op": "request_result_is", "value": "completed"}}]},
    {"id": "t:e", "eligibility": {"op": "all", "args": [{"op": "outcome_is", "node": "t:c", "outcome": "came"}, {"op": "outcome_is", "node": "t:d", "outcome": "came"}]}, "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}],
    "completion_condition": {"op": "outcome_is", "node": "t:e", "outcome": "done"}}"#;

/// Runs the busy graph to quiescence with at most `per_epoch` selections an epoch, answering each world request in
/// node order once nothing else can run; the semantic result.
fn run_busy(per_epoch: usize) -> (Value, Vec<(String, Option<String>)>) {
    let w = world();
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.max_occurrences_per_epoch = per_epoch;
    let (mut dom, inst) = start_with(cfg, BUSY, &w);
    let mut answered = 0;
    for _ in 0..40 {
        let r = dom.process_epoch(&w, 100).unwrap();
        if r.occurrences_selected > 0 || r.work_limit_reached {
            continue;
        }
        let mut open: Vec<(String, String)> = dom.read_pending_requests(Some("world")).iter().map(|r| (dom.instances[&inst].occurrences[&r.occurrence_id].node_id.clone(), r.request_id.clone())).collect();
        open.sort();
        let Some((_, req)) = open.first().cloned() else { break };
        answered += 1;
        result(&mut dom, &format!("cmd:answer:{answered}"), &req, "completed").unwrap();
    }
    let mut outcomes: Vec<(String, Option<String>)> = dom.instances[&inst].occurrences.values().map(|o| (o.node_id.clone(), o.outcome_id.clone())).collect();
    outcomes.sort();
    (dom.instances[&inst].semantic_state(), outcomes)
}

#[test]
fn at45_limited_and_unlimited_execution_give_equal_semantic_results() {
    let unlimited = run_busy(64);
    let limited = run_busy(1);
    assert_eq!(limited, unlimited);
    assert_eq!(unlimited.0.get("status"), Some(&Value::from("resolved")), "{:?}", unlimited.0);
}

#[test]
fn at46_a_required_unsupported_capability_prevents_activation() {
    let pack = load::content_pack(
        &json::parse(&format!(r#"{{"pack_id": "t:pack", "required_capabilities": ["action.submit"], "graphs": {{"t:g": {{"nodes": [{}], "completion_condition": {{"op": "lit", "value": "false"}}}}}}}}"#, ask("t:fetch", ""))).unwrap(),
    )
    .unwrap();
    let read_only: BTreeSet<String> = ["state.query", "history.read"].iter().map(|s| s.to_string()).collect();
    let err = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack.clone(), &read_only).err().expect("refused");
    assert_eq!(err.code, ErrorCode::MissingCapability);
    assert!(err.message.contains("action.submit"), "{}", err.message);
    assert!(OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &world().capabilities()).is_ok());
}

#[test]
fn at48_an_observational_node_issues_no_world_changing_request() {
    let bad = pack_of(&format!(r#"{{"nodes": [{}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#, ask("t:meddle", r#", "policy": "observational""#)));
    let report = OmenDomain::validate_content(&bad);
    assert!(!report.valid);
    assert!(report.diagnostics.iter().any(|d| d.definition_id == "t:meddle"), "{:?}", report.diagnostics);
    // A valid observational node runs and asks the world for nothing.
    let w = world();
    let (mut dom, inst) = start(
        r#"{"nodes": [{"id": "t:watch", "policy": "observational", "outcomes": [{"id": "seen", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "establish_assertion", "proposition": "t:seen"}]}]}],
           "completion_condition": {"op": "lit", "value": "false"}}"#,
        &w,
    );
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(occs(&dom, &inst, "t:watch")[0].outcome_id.as_deref(), Some("seen"));
    assert!(dom.outbox.is_empty());
    assert!(dom.read_pending_requests(None).is_empty());

    // Spec 13, 21.2 (tw 496): an outcome-effect world request on an observational node is refused at validation.
    let bad_outcome = pack_of(
        r#"{"nodes": [{"id": "t:obs_out", "kind": "world_action", "policy": "observational",
            "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"},
                          "effects": [{"type": "request_world_action", "action": "t:act"}]}]}],
           "completion_condition": {"op": "lit", "value": "false"}}"#,
    );
    let rep_out = OmenDomain::validate_content(&bad_outcome);
    assert!(!rep_out.valid && rep_out.diagnostics.iter().any(|d| d.definition_id == "t:obs_out" && d.code == "POLICY_VIOLATION"), "{:?}", rep_out.diagnostics);

    // Spec 21.2 (tw 496): a domain running in observational_profile issues NO world-changing requests at runtime
    // even for a valid Rust-built Hybrid pack with a world_action node (and records policy.blocked).
    let mut g = omen::GraphDef::new("t:obs_prof", 1);
    let mut act = omen::NodeDef::new("t:act_node", "main", omen::NodeKind::WorldAction);
    act.policy = omen::ControlPolicy::Hybrid;
    act.start_effects.push(omen::NarrativeEffect::RequestWorldAction { action_type: "t:mutate".into(), actor_role: None, parameters: Value::map([]) });
    act.outcomes.push(omen::OutcomeDef { id: "ok".into(), when: omen::CondExpr::Lit(omen::TriBool::True), order: Some(1), effects: vec![] });
    g.add_node(act);
    g.completion_condition = omen::CondExpr::Lit(omen::TriBool::False);
    let mut p_rust = omen::ContentPack::new("t:rust_obs", "1");
    p_rust.add_graph(g);
    let mut cfg = DomainConfig::new("d:obs", "w", 1);
    cfg.observational_profile = true;
    let mut dom_obs = OmenDomain::create_domain(cfg, p_rust, &w.capabilities()).unwrap();
    dom_obs.instantiate_graph("t:obs_prof", BTreeMap::new(), "cmd:1").unwrap();
    dom_obs.process_epoch(&w, 10).unwrap();
    assert!(dom_obs.outbox.is_empty(), "observational profile must issue ZERO world requests at run time: {:?}", dom_obs.outbox);
    assert!(dom_obs.journal.iter().any(|e| e.event_type == "policy.blocked"), "runtime policy block must be journaled");
    dom_obs.check_invariants().unwrap();
}
