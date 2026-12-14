//! The semantic edges of spec 10, loaded from data and acting at run time. "Evaluate dependency edges as conditions.
//! Process effect edges once for each matching committed source occurrence and edge ID. Record their idempotency
//! keys. Multiple suspension tokens shall remain independent. A resume shall not remove an unrelated token."

use nexus::{json, ErrorCode, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, ContentPack, DomainConfig, ObligationStatus, OccurrenceStatus, OmenDomain, RequestStatus};
use std::collections::BTreeMap;

fn pack(nodes: &str, edges: &str, extra: &str) -> nexus::Result<ContentPack> {
    let text = format!(
        r#"{{"pack_id": "t:pack", "graphs": {{"t:g": {{"nodes": {nodes}, "edges": {edges}, "completion_condition": {{"op": "lit", "value": "false"}}{extra}}}}}}}"#
    );
    load::content_pack(&json::parse(&text).expect("test JSON parses"))
}

/// A node that resolves at once when the fact `go:<name>` is true, with the outcome the fact `ans:<name>` names
/// (`yes` or `no`, `done` when the fact is absent).
fn step(name: &str, extra: &str) -> String {
    format!(
        r#"{{"id": "t:{name}", "eligibility": {{"op": "fact_equals", "key": "go:{name}", "value": true}}{extra},
            "outcomes": [{{"id": "yes", "when": {{"op": "fact_equals", "key": "ans:{name}", "value": "yes"}}, "order": 1}},
                         {{"id": "no", "when": {{"op": "fact_equals", "key": "ans:{name}", "value": "no"}}, "order": 2}},
                         {{"id": "done", "when": {{"op": "lit", "value": "true"}}, "order": 3}}]}}"#
    )
}

/// A node that asks the world and waits for its answer.
fn waiting(name: &str, extra: &str) -> String {
    format!(
        r#"{{"id": "t:{name}", "kind": "world_action", "eligibility": {{"op": "fact_equals", "key": "go:{name}", "value": true}}{extra},
            "start_effects": [{{"type": "request_world_action", "action": "t:act"}}],
            "outcomes": [{{"id": "done", "when": {{"op": "request_result_is", "value": "completed"}}, "order": 1}},
                         {{"id": "failed", "when": {{"op": "request_result_is", "value": "failed"}}, "order": 2}}]}}"#
    )
}

fn edge(id: &str, kind: &str, source: &str, target: &str, extra: &str) -> String {
    format!(r#"{{"id": "t:{id}", "kind": "{kind}", "source": "t:{source}", "target": "t:{target}"{extra}}}"#)
}

struct Run {
    w: ReferenceNarrativeWorld,
    dom: OmenDomain,
    inst: String,
}

impl Run {
    fn new(p: ContentPack) -> Self {
        let w = ReferenceNarrativeWorld::new("w");
        let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).expect("valid pack");
        let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap();
        Run { w, dom, inst }
    }

    /// Sets the facts and runs an epoch at the next tick.
    fn tick(&mut self, facts: &[(&str, Value)]) -> omen::EpochResult {
        for (k, v) in facts {
            self.w.set_fact(k, v.clone());
        }
        self.w.advance_tick(1);
        self.dom.process_epoch(&self.w, 10).unwrap()
    }

    fn occs(&self, node: &str) -> Vec<omen::Occurrence> {
        let mut v: Vec<_> = self.dom.instances[&self.inst].occurrences.values().filter(|o| o.node_id == format!("t:{node}")).cloned().collect();
        v.sort_by_key(|o| o.selected_tick);
        v
    }

    fn reason(r: &omen::EpochResult, node: &str) -> Option<String> {
        r.deferred.iter().find(|(_, n, _)| *n == format!("t:{node}")).map(|(_, _, why)| why.clone())
    }

    fn result(&mut self, cmd: &str, node: &str, status: &str) {
        let req = self.occs(node).last().unwrap().request_ids[0].clone();
        self.dom.submit_input(cmd, "core:record_task_result", None, Value::map([("request_id", req.as_str().into()), ("status", status.into())])).unwrap();
    }

    fn edge_events(&self) -> Vec<(String, String)> {
        self.dom
            .journal
            .iter()
            .filter(|e| e.event_type == "edge.processed")
            .map(|e| (e.payload.get("edge_id").and_then(Value::as_str).unwrap().to_string(), e.payload.get("source_occurrence_id").and_then(Value::as_str).unwrap().to_string()))
            .collect()
    }
}

fn t() -> Value {
    true.into()
}

#[test]
fn enables_edges_open_their_target_once_each_named_gate_has_a_matching_source_outcome() {
    // Two gates for c: the door, which a (with yes) or b opens, and the key, which d opens.
    let nodes = format!("[{}, {}, {}, {}]", step("a", ""), step("b", ""), step("c", ""), step("d", ""));
    let edges = format!(
        "[{}, {}, {}]",
        edge("a_door", "enables", "a", "c", r#", "source_outcome": "yes", "token": "t:door""#),
        edge("b_door", "enables", "b", "c", r#", "token": "t:door""#),
        edge("d_key", "enables", "d", "c", r#", "token": "t:key""#)
    );
    let mut run = Run::new(pack(&nodes, &edges, "").unwrap());
    let r = run.tick(&[("go:c", t()), ("go:a", t()), ("ans:a", "no".into())]);
    assert_eq!(run.occs("a")[0].outcome_id.as_deref(), Some("no"));
    assert_eq!(Run::reason(&r, "c").as_deref(), Some("DEPENDENCY_BLOCKED"), "a's outcome is not the one that opens the door");
    let r = run.tick(&[("go:b", t())]);
    assert_eq!(Run::reason(&r, "c").as_deref(), Some("DEPENDENCY_BLOCKED"), "the door is open, the key gate is not");
    assert!(run.occs("c").is_empty());
    let expl = run.dom.explain_candidate(&run.inst, "t:c", &run.w).unwrap();
    assert_eq!((expl.status, expl.reason.as_str()), (omen::CandidateStatus::Blocked, "DEPENDENCY_BLOCKED"));
    run.tick(&[("go:d", t())]);
    assert_eq!(run.occs("c").len(), 1, "both gates open: c is selected");
}

#[test]
fn an_excludes_edge_reserves_a_key_and_keeps_both_ends_from_achieving_their_outcomes() {
    let nodes = format!("[{}, {}]", waiting("a", r#", "priority": 50, "repeat": {"max_count": 3}"#), step("b", r#", "priority": 10"#));
    let edges = format!("[{}, {}]", edge("a_x_b", "excludes", "a", "b", r#", "source_outcome": "done""#), edge("b_x_a", "excludes", "b", "a", r#", "source_outcome": "done""#));
    let mut run = Run::new(pack(&nodes, &edges, "").unwrap());
    // a and b are both eligible; a ranks first and takes the edge's key, so b is deferred while a is in flight.
    let r = run.tick(&[("go:a", t()), ("go:b", t())]);
    assert_eq!(run.occs("a").len(), 1);
    assert!(run.occs("b").is_empty());
    assert_eq!(Run::reason(&r, "b").as_deref(), Some("EXCLUSION_RESERVED"), "{r:?}");
    let key = format!("edge:{}:t:a_x_b", run.inst);
    assert_eq!(run.dom.reservations.get(&key), Some(&run.occs("a")[0].occurrence_id));
    // a fails: its outcome is not the excluding one, the key is released, b runs and achieves done.
    run.result("cmd:1", "a", "failed");
    run.tick(&[("go:a", false.into())]);
    assert_eq!(run.occs("b")[0].outcome_id.as_deref(), Some("done"));
    // Now a may not achieve its outcomes: it is not selected again, whatever its own conditions say.
    let r = run.tick(&[("go:a", t())]);
    assert_eq!(run.occs("a").len(), 1);
    assert_eq!(Run::reason(&r, "a").as_deref(), Some("EXCLUDED_BY_EDGE: t:b_x_a"), "{r:?}");
    let expl = run.dom.explain_candidate(&run.inst, "t:a", &run.w).unwrap();
    assert_eq!((expl.status, expl.reason.as_str()), (omen::CandidateStatus::Blocked, "EXCLUDED_BY_EDGE: t:b_x_a"));
}

#[test]
fn an_invalidates_edge_invalidates_the_open_occurrences_of_its_target_once() {
    let nodes = format!("[{}, {}]", waiting("errand", ""), step("news", ""));
    let edges = format!("[{}]", edge("news_voids_errand", "invalidates", "news", "errand", r#", "source_outcome": "yes""#));
    let mut run = Run::new(pack(&nodes, &edges, "").unwrap());
    run.tick(&[("go:errand", t())]);
    assert_eq!(run.occs("errand")[0].status, OccurrenceStatus::Active);
    // The news with another outcome does nothing.
    run.tick(&[("go:news", t()), ("ans:news", "no".into())]);
    assert_eq!(run.occs("errand")[0].status, OccurrenceStatus::Active);
    assert!(run.edge_events().is_empty());
    // News with yes would need a second occurrence: the content repeats it once more.
    let nodes = format!("[{}, {}]", waiting("errand", ""), step("news", r#", "repeat": {"max_count": 2, "cooldown_ticks": 1}"#));
    let mut run = Run::new(pack(&nodes, &edges, "").unwrap());
    run.tick(&[("go:errand", t())]);
    run.tick(&[("go:news", t()), ("ans:news", "yes".into())]);
    let errand = &run.occs("errand")[0];
    assert_eq!(errand.status, OccurrenceStatus::Invalidated);
    assert_eq!(run.dom.outbox[&errand.request_ids[0]].status, RequestStatus::CancelRequested);
    let news = run.occs("news")[0].occurrence_id.clone();
    assert_eq!(run.edge_events(), vec![("t:news_voids_errand".to_string(), news.clone())]);
    assert!(run.dom.instances[&run.inst].processed_edge_keys.contains(&format!("t:news_voids_errand|{news}")));
    let inv = run.dom.journal.iter().find(|e| e.event_type == "node.invalidated").unwrap();
    assert_eq!(inv.payload.get("edge_id"), Some(&Value::from("t:news_voids_errand")));
}

#[test]
fn suspension_tokens_from_edges_are_independent_and_a_resume_removes_only_its_own() {
    let nodes = format!("[{}, {}, {}, {}, {}]", waiting("work", r#", "repeat": {"max_count": 2, "cooldown_ticks": 1}"#), step("storm", ""), step("night", ""), step("calm", ""), step("dawn", ""));
    let edges = format!(
        "[{}, {}, {}, {}]",
        edge("storm_stops", "suspends", "storm", "work", r#", "token": "t:storm""#),
        edge("night_stops", "suspends", "night", "work", r#", "token": "t:night""#),
        edge("calm_resumes", "resumes", "calm", "work", r#", "token": "t:storm""#),
        edge("dawn_resumes", "resumes", "dawn", "work", r#", "token": "t:night""#)
    );
    let mut run = Run::new(pack(&nodes, &edges, "").unwrap());
    run.tick(&[("go:work", t())]);
    assert_eq!(run.occs("work")[0].status, OccurrenceStatus::Active);
    run.tick(&[("go:work", false.into()), ("go:storm", t())]);
    run.tick(&[("go:night", t())]);
    let work = run.occs("work")[0].clone();
    assert_eq!(work.status, OccurrenceStatus::Suspended);
    assert_eq!(work.suspension_tokens.iter().cloned().collect::<Vec<_>>(), vec!["t:night", "t:storm"]);
    // The calm removes the storm's token and not the night's: still suspended, and while the node holds a token it
    // starts no other occurrence, though its own condition holds again.
    let r = run.tick(&[("go:calm", t()), ("go:work", t())]);
    let work = run.occs("work")[0].clone();
    assert_eq!(work.suspension_tokens.iter().cloned().collect::<Vec<_>>(), vec!["t:night"]);
    assert_eq!(work.status, OccurrenceStatus::Suspended);
    assert_eq!(Run::reason(&r, "work").as_deref(), Some("SUSPENDED: t:night"), "{r:?}");
    assert_eq!(run.occs("work").len(), 1);
    // Dawn removes the last token: the occurrence is active again, and the node may start its second.
    run.tick(&[("go:dawn", t())]);
    let work = run.occs("work");
    assert!(work[0].suspension_tokens.is_empty());
    assert_eq!(work[0].status, OccurrenceStatus::Active);
    assert!(run.dom.instances[&run.inst].node_suspensions.get("t:work").map_or(true, |s| s.is_empty()));
    assert_eq!(work.len(), 2);
    let kinds: Vec<String> = run.dom.journal.iter().filter(|e| e.event_type == "node.suspended" || e.event_type == "node.resumed").map(|e| e.event_type.clone()).collect();
    assert_eq!(kinds, vec!["node.suspended", "node.resumed"], "the occurrence was suspended once and resumed once");
    run.dom.check_invariants().unwrap();
}

#[test]
fn an_escalates_edge_adds_its_urgency_once_for_each_source_occurrence() {
    let nodes = format!("[{}, {}]", step("alarm", r#", "repeat": {"max_count": 2, "cooldown_ticks": 1}"#), step("guard", ""));
    let edges = format!("[{}]", edge("alarm_presses", "escalates", "alarm", "guard", r#", "urgency_delta": 7"#));
    let mut run = Run::new(pack(&nodes, &edges, "").unwrap());
    run.tick(&[("go:alarm", t())]);
    assert_eq!(run.dom.instances[&run.inst].urgency_adjustments.get("t:guard"), Some(&7));
    run.tick(&[]);
    assert_eq!(run.dom.instances[&run.inst].urgency_adjustments.get("t:guard"), Some(&14));
    let alarms: Vec<String> = run.occs("alarm").iter().map(|o| o.occurrence_id.clone()).collect();
    assert_eq!(run.edge_events(), alarms.iter().map(|o| ("t:alarm_presses".to_string(), o.clone())).collect::<Vec<_>>());
    // A checkpoint keeps the keys, and a restored domain does not apply the edge again.
    let cp = run.dom.export_checkpoint();
    let mut back = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(&nodes, &edges, "").unwrap(), &run.w.capabilities()).unwrap();
    back.restore_checkpoint(&cp).unwrap();
    assert_eq!(back.instances[&run.inst].processed_edge_keys, run.dom.instances[&run.inst].processed_edge_keys);
    run.w.advance_tick(1);
    back.process_epoch(&run.w, 10).unwrap();
    assert_eq!(back.instances[&run.inst].urgency_adjustments.get("t:guard"), Some(&14));
}

#[test]
fn a_resolves_edge_disposes_the_obligation_it_names_with_the_source_outcome() {
    let nodes = format!("[{}, {}]", step("borrow", ""), step("repay", ""));
    let edges = format!("[{}]", edge("repay_settles", "resolves", "repay", "borrow", r#", "source_outcome": "yes", "token": "t:debt", "status": "fulfilled""#));
    let obligations = r#", "obligations": [{"id": "t:debt", "open_on": "t:borrow", "permitted_dispositions": ["yes", "forgiven"], "deadline_ticks": 50}]"#;
    let mut run = Run::new(pack(&nodes, &edges, obligations).unwrap());
    run.tick(&[("go:borrow", t())]);
    let ob = |run: &Run| run.dom.instances[&run.inst].obligations.values().next().unwrap().clone();
    assert_eq!(ob(&run).status, ObligationStatus::Open);
    run.tick(&[("go:repay", t()), ("ans:repay", "yes".into())]);
    let o = ob(&run);
    assert_eq!((o.status, o.disposition.as_deref()), (ObligationStatus::Fulfilled, Some("yes")));
    let processed = run.dom.journal.iter().find(|e| e.event_type == "edge.processed").unwrap().event_id.clone();
    let disposed = run.dom.journal.iter().find(|e| e.event_type == "obligation.disposed").unwrap();
    assert_eq!(disposed.cause_event_refs, vec![processed], "the disposition names the edge that caused it (spec 17: a cause event)");

    // A resolves edge names an obligation of the graph, and the outcome it disposes with is one that obligation permits.
    for bad in [r#", "source_outcome": "yes""#, r#", "source_outcome": "yes", "token": "t:nothing""#, r#", "source_outcome": "no", "token": "t:debt""#, r#", "token": "t:debt""#] {
        let p = pack(&nodes, &format!("[{}]", edge("e", "resolves", "repay", "borrow", bad)), obligations).unwrap();
        let report = OmenDomain::validate_content(&p);
        assert!(!report.valid, "{bad}: {:?}", report.diagnostics);
        assert!(report.diagnostics.iter().any(|d| d.definition_id == "t:e"), "{bad}: {:?}", report.diagnostics);
    }
    assert_eq!(pack(&nodes, &format!("[{}]", edge("e", "resolves", "repay", "borrow", r#", "status": "open""#)), obligations).unwrap_err().code, ErrorCode::InvalidSchema);
}

#[test]
fn a_recontextualizes_edge_links_the_new_interpretation_to_the_previous_one_and_keeps_both() {
    let told = |name: &str, prop: &str| {
        format!(
            r#"{{"id": "t:{name}", "eligibility": {{"op": "fact_equals", "key": "go:{name}", "value": true}},
               "outcomes": [{{"id": "told", "when": {{"op": "lit", "value": "true"}}, "effects": [{{"type": "establish_assertion", "proposition": "{prop}"}}]}}]}}"#
        )
    };
    // With a token: the edge makes the new interpretation itself, superseding the target's.
    let nodes = format!("[{}, {}]", told("legend", "t:hero"), step("truth", ""));
    let edges = format!("[{}]", edge("truth_recasts", "recontextualizes", "truth", "legend", r#", "token": "t:coward""#));
    let mut run = Run::new(pack(&nodes, &edges, "").unwrap());
    run.tick(&[("go:legend", t())]);
    run.tick(&[("go:truth", t())]);
    let assertions: Vec<omen::AssertionRecord> = run.dom.instances[&run.inst].assertions.values().cloned().collect();
    let hero = assertions.iter().find(|a| a.proposition == "t:hero").unwrap();
    let coward = assertions.iter().find(|a| a.proposition == "t:coward").unwrap();
    assert!(!hero.active, "the earlier interpretation is kept, no longer current");
    assert!(coward.active);
    assert_eq!(coward.supersedes.as_deref(), Some(hero.assertion_id.as_str()));
    let resolved_legend = run.dom.journal.iter().find(|e| e.event_type == "node.resolved" && e.node_id.as_deref() == Some("t:legend")).unwrap().event_id.clone();
    let re = run.dom.journal.iter().find(|e| e.event_type == "assertion.reinterpreted").unwrap();
    assert!(re.cause_event_refs.contains(&resolved_legend), "linked to the event it reinterprets: {:?}", re.cause_event_refs);

    // Without a token (as authored content does when the source's own outcome supersedes the assertion): the
    // interpretation is the source's, already linked; the edge is recorded with the link and changes nothing more.
    let supersede = r#"{"id": "t:truth", "eligibility": {"op": "fact_equals", "key": "go:truth", "value": true},
        "outcomes": [{"id": "told", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "supersede_assertion", "old": "t:hero", "new": "t:coward"}]}]}"#;
    let nodes = format!("[{}, {supersede}]", told("legend", "t:hero"));
    let edges = format!("[{}]", edge("truth_recasts", "recontextualizes", "truth", "legend", r#", "source_outcome": "told""#));
    let mut run = Run::new(pack(&nodes, &edges, "").unwrap());
    run.tick(&[("go:legend", t())]);
    run.tick(&[("go:truth", t())]);
    assert_eq!(run.dom.instances[&run.inst].assertions.len(), 2);
    assert_eq!(run.dom.journal.iter().filter(|e| e.event_type == "assertion.reinterpreted").count(), 1);
    let processed = run.dom.journal.iter().find(|e| e.event_type == "edge.processed").unwrap();
    assert!(processed.cause_event_refs.iter().any(|c| run.dom.journal.iter().any(|e| e.event_id == *c && e.node_id.as_deref() == Some("t:legend"))));
}

#[test]
fn an_edge_outcome_filter_names_an_outcome_of_its_source() {
    let nodes = format!("[{}, {}]", step("a", ""), step("b", ""));
    let p = pack(&nodes, &format!("[{}]", edge("e", "escalates", "a", "b", r#", "source_outcome": "maybe""#)), "").unwrap();
    let report = OmenDomain::validate_content(&p);
    assert!(report.diagnostics.iter().any(|d| d.code == "UNKNOWN_REFERENCE" && d.definition_id == "t:e" && d.message.contains("maybe")), "{:?}", report.diagnostics);
}
