//! Repeat limits per binding (spec 12.1: "Define a repeat key from the node ID, repeat scope, and configured
//! binding key ... A once-only node shall not produce multiple concurrent occurrences for the same repeat key").
//! Before: a count and a cooldown for the node only, so "once per person" could not be said.

use nexus::{ErrorCode, Value};
use omen::logic::{CondExpr, TriBool};
use omen::provider::ReferenceNarrativeWorld;
use omen::schema::{RepeatPolicy, RepeatScope};
use omen::{CandidateStatus, ContentPack, DomainConfig, GraphDef, NarrativeEffect, NodeDef, NodeKind, OccurrenceStatus, OmenDomain, OutcomeDef, RoleDef, WorldView};
use std::collections::BTreeMap;

const INTERVIEW: &str = "example:interview";

/// Three people; a witness is bound among them; the interview resolves at once.
fn pack(scope: RepeatScope, max_count: u32) -> ContentPack {
    let mut g = GraphDef::new("example:hearing", 1);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    g.add_role(RoleDef::dynamic("example:witness", "individual"));
    let mut sit = NodeDef::new(INTERVIEW, "arc", NodeKind::Narrative);
    sit.roles = vec!["example:witness".into()];
    sit.repeat = RepeatPolicy { scope, max_count, cooldown_ticks: 0, count_on_select: true };
    sit.outcomes = vec![OutcomeDef { id: "heard".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(sit);
    let mut pack = ContentPack::new("example:hearing_pack", "1");
    pack.add_graph(g);
    pack
}

fn world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("w");
    for id in ["person:a", "person:b", "person:c"] {
        w.add_entity(id, "individual", true);
    }
    w
}

fn witnesses_of(dom: &OmenDomain, inst: &str) -> Vec<String> {
    dom.instances[inst].occurrences.values().map(|o| o.bindings["example:witness"][0].clone()).collect()
}

#[test]
fn once_per_person_the_node_runs_again_for_someone_else_and_never_twice_for_one_person() {
    let mut w = world();
    let scope = RepeatScope::Binding { roles: vec!["example:witness".into()] };
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(scope.clone(), 1), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:hearing", BTreeMap::new(), "i1").unwrap();

    // a is interviewed.
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a"]);
    // a leaves: b is interviewed. For b it has not run; the node as a whole has.
    w.set_available("person:a", false);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a", "person:b"]);
    // a comes back and b leaves: nobody is left un-interviewed, so nothing runs, and the epoch says why.
    w.set_available("person:a", true);
    w.set_available("person:b", false);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 0, "{:?}", witnesses_of(&dom, &inst));
    assert_eq!(r.deferred, vec![(inst.clone(), INTERVIEW.to_string(), "REPEAT_EXHAUSTED".to_string())]);
    // c could still be interviewed: with c the only one available, it runs once more.
    w.set_available("person:a", false);
    w.set_available("person:c", false);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a", "person:b"]);
    w.set_available("person:c", true);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a", "person:b", "person:c"]);
    dom.check_invariants().unwrap();
}

#[test]
fn the_same_content_with_an_instance_scope_stops_after_max_count_whatever_the_binding() {
    // Without a scope (and in old content that names none) the count is the node's, as before.
    let mut w = world();
    let mut p = pack(RepeatScope::Instance, 2);
    // One interview a tick, so the two are spread over the ticks of the story.
    p.graphs.get_mut("example:hearing").unwrap().nodes.get_mut(INTERVIEW).unwrap().repeat.cooldown_ticks = 1;
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:hearing", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    w.set_available("person:a", false);
    w.advance_tick(1);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a", "person:b"]);
    w.set_available("person:a", true);
    w.set_available("person:b", false);
    w.advance_tick(1);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a", "person:b"], "whoever would fill it now, the node has run twice: nobody third");
    assert_eq!(r.deferred.iter().find(|d| d.1 == INTERVIEW).map(|d| d.2.as_str()), Some("REPEAT_EXHAUSTED"));
    // The per-node counters SCRIBE and the tests read are the node's totals, whatever the scope.
    assert_eq!(dom.instances[&inst].node_selected_counts[INTERVIEW], 2);
    assert_eq!(dom.instances[&inst].node_terminal_counts[INTERVIEW], 2);
}

#[test]
fn the_cooldown_and_the_count_are_kept_per_repeat_key() {
    let mut w = world();
    let scope = RepeatScope::Binding { roles: vec!["example:witness".into()] };
    let mut p = pack(scope, 5);
    let node = p.graphs.get_mut("example:hearing").unwrap().nodes.get_mut(INTERVIEW).unwrap();
    node.repeat.cooldown_ticks = 3;
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:hearing", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    // Same tick: a is in cooldown; b is another person, so for b the node may run now.
    w.set_available("person:a", false);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a", "person:b"]);
    w.set_available("person:a", true);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 0);
    assert_eq!(r.deferred.iter().find(|d| d.1 == INTERVIEW).map(|d| d.2.as_str()), Some("REPEAT_EXHAUSTED"), "a's cooldown is a's");
    // The role was given to b when a left (spec 11: the replacement is recorded); b leaves now, so the role is a's
    // again, and a is interviewed again once a's cooldown is over.
    w.set_available("person:b", false);
    w.advance_tick(3);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a", "person:b", "person:a"], "a again once a's cooldown is over");
    let history: Vec<(Vec<String>, Vec<String>, String, i64)> = dom.instances[&inst].bindings["example:witness"].replacement_history.clone();
    let cause = omen::REBOUND_UNAVAILABLE.to_string();
    assert_eq!(
        history,
        vec![(vec!["person:a".to_string()], vec!["person:b".to_string()], cause.clone(), 0), (vec!["person:b".to_string()], vec!["person:a".to_string()], cause, 3)]
    );
    let keys: Vec<(&String, &u32)> = dom.instances[&inst].repeat_selected_counts.iter().collect();
    assert_eq!(keys, vec![(&format!("{INTERVIEW}|example:witness=person:a"), &2), (&format!("{INTERVIEW}|example:witness=person:b"), &1)]);
}

#[test]
fn a_once_only_node_has_not_two_occurrences_in_flight_for_one_person() {
    // Counting terminal outcomes leaves a selected occurrence uncounted; still, a second one for the same person
    // may not start while the first is in flight (spec 12.1).
    let w = world();
    let scope = RepeatScope::Binding { roles: vec!["example:witness".into()] };
    let mut p = pack(scope, 1);
    let node = p.graphs.get_mut("example:hearing").unwrap().nodes.get_mut(INTERVIEW).unwrap();
    node.repeat.count_on_select = false;
    node.kind = NodeKind::HostTask;
    node.outcomes = vec![OutcomeDef { id: "heard".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    node.start_effects = vec![NarrativeEffect::RequestHostTask { task_type: "example:hold_hearing".into(), parameters: Value::map([]) }];
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:hearing", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a"]);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 0, "one in flight for a is the one a may have");
    assert_eq!(r.deferred.iter().find(|d| d.1 == INTERVIEW).map(|d| d.2.as_str()), Some("REPEAT_EXHAUSTED"));
    assert!(dom.instances[&inst].occurrences.values().all(|o| o.status == OccurrenceStatus::Active));
    // It ends: a has had it, and the count of finished attempts is what stands now.
    let req = dom.read_pending_requests(Some("host")).remove(0).request_id;
    dom.submit_input("done", "core:record_task_result", None, Value::map([("request_id", req.as_str().into()), ("status", "completed".into())])).unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].node_terminal_counts[INTERVIEW], 1);
    assert_eq!(witnesses_of(&dom, &inst), vec!["person:a"]);
    dom.check_invariants().unwrap();
}

#[test]
fn the_explanation_says_exhausted_for_the_person_who_would_fill_the_role() {
    let mut w = world();
    let scope = RepeatScope::Binding { roles: vec!["example:witness".into()] };
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(scope, 1), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:hearing", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.explain_candidate(&inst, INTERVIEW, &w).unwrap().status, CandidateStatus::Exhausted, "a has had it and a is who would fill the role");
    w.set_available("person:a", false);
    assert_eq!(dom.explain_candidate(&inst, INTERVIEW, &w).unwrap().status, CandidateStatus::Eligible, "b would fill it now, and b has not had it");
}

#[test]
fn a_binding_scoped_repeat_naming_a_role_the_node_has_not_is_refused() {
    let mut p = pack(RepeatScope::Binding { roles: vec!["example:clerk".into()] }, 1);
    let report = OmenDomain::validate_content(&p);
    assert!(!report.valid);
    assert!(report.diagnostics.iter().any(|d| d.code == "UNKNOWN_REFERENCE" && d.definition_id == INTERVIEW && d.message.contains("example:clerk")), "{:?}", report.diagnostics);
    let e = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p.clone(), &world().capabilities()).err().unwrap();
    assert_eq!(e.code, ErrorCode::InvalidSchema);
    // Naming a role the node has is fine.
    p.graphs.get_mut("example:hearing").unwrap().nodes.get_mut(INTERVIEW).unwrap().repeat.scope = RepeatScope::Binding { roles: vec!["example:witness".into()] };
    assert!(OmenDomain::validate_content(&p).valid);
}

#[test]
fn the_scope_is_content_and_old_content_without_it_still_limits_per_instance() {
    let node_of = |repeat: &str| {
        let doc = omen::load::parse_graph_def(
            "example:g",
            &nexus::json::parse(&format!(
                r#"{{"version":1,"roles":[{{"id":"example:witness"}}],
                    "nodes":[{{"id":"example:n","kind":"narrative","roles":["example:witness"],"repeat":{repeat},
                              "outcomes":[{{"id":"done","order":1}}]}}]}}"#
            ))
            .unwrap(),
        )
        .unwrap();
        doc.nodes["example:n"].clone()
    };
    let old = node_of(r#"{"max_count":2,"cooldown_ticks":3,"count_on_select":true}"#);
    assert_eq!((old.repeat.scope.clone(), old.repeat.max_count, old.repeat.cooldown_ticks, old.repeat.count_on_select), (RepeatScope::Instance, 2, 3, true));
    assert_eq!(old.repeat.scope, RepeatPolicy::default().scope, "and the default is the instance");
    let per_person = node_of(r#"{"scope":"binding","key_roles":["example:witness"],"max_count":1}"#);
    assert_eq!(per_person.repeat.scope, RepeatScope::Binding { roles: vec!["example:witness".into()] });
    assert_eq!(per_person.repeat.max_count, 1);
    // A binding scope with no key roles says nothing; it is not content.
    let bad = omen::load::parse_graph_def("example:g", &nexus::json::parse(r#"{"nodes":[{"id":"example:n","repeat":{"scope":"binding","max_count":1}}]}"#).unwrap()).unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidSchema);
    assert!(bad.message.contains("key_roles"), "{}", bad.message);
    let unknown = omen::load::parse_graph_def("example:g", &nexus::json::parse(r#"{"nodes":[{"id":"example:n","repeat":{"scope":"arc"}}]}"#).unwrap()).unwrap_err();
    assert_eq!(unknown.code, ErrorCode::InvalidSchema);
}

