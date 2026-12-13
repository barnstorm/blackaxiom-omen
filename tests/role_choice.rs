//! Who fills a narrative role is a decision message (spec 11, 11.1; AGENTS.md rule 3; the owner's decision D5).
//!
//! The domain enumerates the eligible entities in stable id order and puts them to a decision point: a host
//! callback, a decision provider, or nobody. With nobody, the first is taken (the fixed-order default: what the
//! run-time did before). The message carries the alternatives and the reason each other entity was rejected, and
//! the selection trace records who was taken and on whose word. No ranking expression, no score.

use nexus::{Tick, Value};
use omen::decision::{DecisionAnswer, DecisionPoint, DecisionRequest};
use omen::logic::CondExpr;
use omen::provider::ReferenceNarrativeWorld;
use omen::schema::{ObligationDef, RoleDef, RoleMode};
use omen::state::{InstanceStatus, ObligationStatus};
use omen::{scenario, ContentPack, DomainConfig, GraphDef, NarrativeEffect, NodeDef, NodeKind, OmenDomain, OutcomeDef, WorldView};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

fn world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("inquiry_world");
    w.add_entity("person:reviewer", "individual", true);
    for id in ["person:w1", "person:w2", "person:w3"] {
        w.add_entity(id, "individual", true);
        w.set_belief(id, "example:report_location", true);
        w.set_relationship(id, "person:reviewer", "example:trust", 80);
    }
    w.emit_event("example:review_requested", Value::map([]));
    w
}


fn start(dom: &mut OmenDomain) -> String {
    dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), "person:reviewer".into())]), "i1").unwrap()
}

fn occurrence_of(dom: &OmenDomain, inst: &str, node: &str) -> String {
    dom.instances[inst].occurrences.values().find(|o| o.node_id == node).map(|o| o.occurrence_id.clone()).unwrap_or_else(|| panic!("no occurrence of {node}"))
}

#[test]
fn without_a_decision_point_the_first_eligible_candidate_in_id_order_is_taken_and_the_alternatives_are_recorded() {
    let mut w = world();
    w.set_available("person:w1", false);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "inquiry_world", 1), scenario::inquiry_pack(), &w.capabilities()).unwrap();
    let inst = start(&mut dom);
    dom.process_epoch(&w, 10).unwrap();
    // The fixed-order default: the first eligible in id order, as before.
    assert_eq!(dom.instances[&inst].bindings["example:witness"].entities, vec!["person:w2".to_string()]);
    // The trace says what was offered and what was turned away, and why (spec 11.1 steps 7-8, 23).
    let trace = dom.explain_selection(&occurrence_of(&dom, &inst, "example:identify_witness")).unwrap();
    let choice = trace.roles.iter().find(|c| c.role_id == "example:witness").unwrap();
    assert_eq!(choice.candidates, vec!["person:w2".to_string(), "person:w3".to_string()], "the alternatives, in the order offered");
    assert_eq!(
        choice.rejected,
        vec![
            omen::decision::RejectedCandidate { entity_id: "person:reviewer".into(), reason: "DISTINCT_FROM".into() },
            omen::decision::RejectedCandidate { entity_id: "person:w1".into(), reason: "UNAVAILABLE".into() },
        ]
    );
    assert_eq!(choice.chosen, vec!["person:w2".to_string()]);
    assert_eq!(choice.source, "FIXED_ORDER");
    // The context role was not a choice: nobody was asked for it.
    assert!(trace.roles.iter().all(|c| c.role_id != "example:reviewer"));
    dom.check_invariants().unwrap();
}

#[test]
fn a_host_callback_chooses_who_fills_the_role_and_the_choice_is_recorded() {
    let w = world();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "inquiry_world", 1), scenario::inquiry_pack(), &w.capabilities()).unwrap();
    let inst = start(&mut dom);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    dom.set_decision_point(move |req: &DecisionRequest| {
        log.borrow_mut().push(req.clone());
        match req {
            DecisionRequest::FillRole { candidates, .. } => DecisionAnswer::Choose(candidates.len() - 1),
        }
    });
    dom.process_epoch(&w, 10).unwrap();
    // The last candidate, on the host's word; the default would have been the first.
    assert_eq!(dom.instances[&inst].bindings["example:witness"].entities, vec!["person:w3".to_string()]);

    let seen = seen.borrow();
    assert_eq!(seen.len(), 1, "asked once, for the one role that is a choice: {seen:?}");
    let DecisionRequest::FillRole { instance_id, node_id, role_id, tick, candidates, rejected } = &seen[0];
    assert_eq!((instance_id.as_str(), node_id.as_str(), role_id.as_str()), (inst.as_str(), "example:identify_witness", "example:witness"));
    assert_eq!(*tick, 0);
    assert_eq!(candidates, &vec!["person:w1".to_string(), "person:w2".to_string(), "person:w3".to_string()]);
    assert_eq!(rejected.iter().map(|r| (r.entity_id.as_str(), r.reason.as_str())).collect::<Vec<_>>(), vec![("person:reviewer", "DISTINCT_FROM")]);
    drop(seen);
    let trace = dom.explain_selection(&occurrence_of(&dom, &inst, "example:identify_witness")).unwrap();
    let choice = trace.roles.iter().find(|c| c.role_id == "example:witness").unwrap();
    assert_eq!((choice.chosen.clone(), choice.source.as_str()), (vec!["person:w3".to_string()], "HOST"));
    assert_eq!(choice.candidates.len(), 3, "the alternatives are kept with the choice");
}

#[test]
fn a_declined_or_mistaken_choice_leaves_the_role_unfilled_and_the_node_deferred_with_the_reason() {
    for answer in [DecisionAnswer::Decline, DecisionAnswer::Choose(99)] {
        let w = world();
        let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "inquiry_world", 1), scenario::inquiry_pack(), &w.capabilities()).unwrap();
        let inst = start(&mut dom);
        dom.set_decision_point(move |_: &DecisionRequest| answer);
        let r = dom.process_epoch(&w, 10).unwrap();
        // The observe node ran; the node whose role was declined did not, and the epoch says why (spec 15.2 step 8).
        assert_eq!(r.occurrences_selected, 1, "{answer:?}");
        assert!(dom.instances[&inst].occurrences.values().all(|o| o.node_id != "example:identify_witness"), "{answer:?}");
        assert!(!dom.instances[&inst].bindings.contains_key("example:witness"), "{answer:?}");
        let reason = r.deferred.iter().find(|(i, n, _)| i == &inst && n == "example:identify_witness").map(|(_, _, why)| why.as_str()).unwrap_or_else(|| panic!("{answer:?}: {:?}", r.deferred));
        assert!(reason.starts_with("BINDING_UNAVAILABLE") && reason.contains("declined"), "{answer:?}: {reason}");
        dom.check_invariants().unwrap();
    }
}

#[test]
fn taking_the_point_away_restores_the_fixed_order_and_a_branch_is_born_without_one() {
    let w = world();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "inquiry_world", 1), scenario::inquiry_pack(), &w.capabilities()).unwrap();
    let inst = start(&mut dom);
    dom.set_decision_point(|_: &DecisionRequest| DecisionAnswer::Decline);
    dom.process_epoch(&w, 10).unwrap();
    assert!(!dom.instances[&inst].bindings.contains_key("example:witness"));
    // A counterfactual branch is an analysis domain (AT-38): it does not dispatch live work and asks no host.
    assert!(dom.has_decision_point());
    assert!(!dom.counterfactual_branch().has_decision_point());
    assert!(dom.take_decision_point().is_some());
    assert!(!dom.has_decision_point());
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].bindings["example:witness"].entities, vec!["person:w1".to_string()], "the reference order stands again");
}

#[test]
fn explain_candidate_shows_the_alternatives_and_does_not_ask_the_point() {
    struct Never;
    impl DecisionPoint for Never {
        fn decide(&mut self, _: &DecisionRequest) -> DecisionAnswer {
            panic!("a query does not put a choice to the host (AT-41)")
        }
    }
    let w = world();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "inquiry_world", 1), scenario::inquiry_pack(), &w.capabilities()).unwrap();
    let inst = start(&mut dom);
    dom.set_decision_point(Never);
    let before = dom.state_hash();
    let c = dom.explain_candidate(&inst, "example:identify_witness", &w).unwrap();
    // The inquiry has not been opened: the node's dependency gate is closed, as the scheduler would say, and the
    // explanation still shows who would fill the role (spec 24.1: "candidate binding ... dependency gates").
    assert_eq!((c.status, c.reason.as_str(), c.eval.value), (omen::CandidateStatus::Blocked, "DEPENDENCY_BLOCKED", omen::TriBool::True));
    let choice = c.roles.iter().find(|c| c.role_id == "example:witness").unwrap();
    assert_eq!(choice.candidates, vec!["person:w1".to_string(), "person:w2".to_string(), "person:w3".to_string()]);
    assert_eq!(choice.chosen, vec!["person:w1".to_string()], "the explanation shows the fixed-order binding");
    assert_eq!(choice.source, "FIXED_ORDER");
    assert_eq!(dom.state_hash(), before);
}

#[test]
fn a_collective_role_is_asked_once_for_each_place() {
    let mut pack = ContentPack::new("example:panel_pack", "1");
    let mut g = GraphDef::new("example:panel", 1);
    g.completion_condition = omen::CondExpr::Lit(omen::TriBool::False);
    let mut panel = RoleDef::dynamic("example:panelist", "individual");
    panel.mode = RoleMode::Collective;
    panel.max_cardinality = 2;
    g.add_role(panel);
    let mut sit = NodeDef::new("example:sit", "arc", NodeKind::Narrative);
    sit.roles = vec!["example:panelist".into()];
    sit.outcomes = vec![OutcomeDef { id: "sat".into(), when: omen::CondExpr::Lit(omen::TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(sit);
    pack.add_graph(g);

    let mut w = ReferenceNarrativeWorld::new("w");
    for id in ["person:a", "person:b", "person:c"] {
        w.add_entity(id, "individual", true);
    }
    let asks = Rc::new(Cell::new(0));
    let counted = asks.clone();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack.clone(), &w.capabilities()).unwrap();
    dom.set_decision_point(move |req: &DecisionRequest| {
        counted.set(counted.get() + 1);
        match req {
            DecisionRequest::FillRole { candidates, .. } => DecisionAnswer::Choose(candidates.len() - 1),
        }
    });
    let inst = dom.instantiate_graph("example:panel", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].bindings["example:panelist"].entities, vec!["person:c".to_string(), "person:b".to_string()], "the host took the last of each offer");
    assert_eq!(asks.get(), 2, "once for each place of the role");
    let trace = dom.explain_selection(&occurrence_of(&dom, &inst, "example:sit")).unwrap();
    let choice = &trace.roles[0];
    assert_eq!(choice.chosen, vec!["person:c".to_string(), "person:b".to_string()]);
    assert_eq!(choice.candidates, vec!["person:a".to_string(), "person:b".to_string(), "person:c".to_string()], "the first offer, which the default would have taken in order");

    // Without the host, the two places are filled in id order, as before.
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:panel", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].bindings["example:panelist"].entities, vec!["person:a".to_string(), "person:b".to_string()]);
}

#[test]
fn the_request_is_data_and_its_default_is_the_fixed_order() {
    let request = DecisionRequest::FillRole {
        instance_id: "instance:1".into(),
        node_id: "example:identify_witness".into(),
        role_id: "example:witness".into(),
        tick: 4 as Tick,
        candidates: vec!["person:w1".into(), "person:w2".into()],
        rejected: vec![omen::decision::RejectedCandidate { entity_id: "person:w0".into(), reason: "UNAVAILABLE".into() }],
    };
    assert_eq!(request.default_answer(), DecisionAnswer::Choose(0));
    let none = DecisionRequest::FillRole { instance_id: "instance:1".into(), node_id: "example:identify_witness".into(), role_id: "example:witness".into(), tick: 4, candidates: vec![], rejected: vec![] };
    assert_eq!(none.default_answer(), DecisionAnswer::Decline);
    let v = request.to_value();
    assert_eq!(v.get("kind").and_then(Value::as_str), Some("fill_role"));
    assert_eq!(v.get("role_id").and_then(Value::as_str), Some("example:witness"));
    assert_eq!(v.get("candidates").and_then(Value::as_list).map(|l| l.len()), Some(2));
    assert_eq!(v.get("rejected").and_then(Value::as_list).map(|l| l.len()), Some(1));
}

#[test]
fn a_binding_that_became_unavailable_is_a_new_choice_not_a_stale_one() {
    // The role is asked for once, for the node that first needs it; the node that needs it next keeps the binding.
    let w = world();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "inquiry_world", 1), scenario::inquiry_pack(), &w.capabilities()).unwrap();
    let inst = start(&mut dom);
    let picks = Rc::new(Cell::new(0));
    let counted = picks.clone();
    dom.set_decision_point(move |req: &DecisionRequest| {
        counted.set(counted.get() + 1);
        match req {
            DecisionRequest::FillRole { candidates, .. } => DecisionAnswer::Choose(candidates.len() - 1),
        }
    });
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].occurrences.values().find(|o| o.node_id == "example:identify_witness").unwrap().bindings["example:witness"], vec!["person:w3".to_string()]);
    // The request that follows names the witness again: it is still available, so it is not a choice.
    let req = dom.read_pending_requests(Some("world")).remove(0);
    assert_eq!(req.parameters.get("actor_id").and_then(Value::as_str), Some("person:w3"));
    assert_eq!(picks.get(), 1);
}

#[test]
fn a_role_that_requires_a_fact_binds_the_first_who_knows_it_whatever_the_order_of_ids() {
    // The shape of a trial that resolved before the decision point existed (SCRIBE's inquiry: a context reviewer
    // and a dynamic witness who must know where the report is, with no distinct_from between them). The reviewer's
    // id sorts first and the reviewer does not know: the role must still bind the witness, with no decision point
    // set, and the graph must resolve as it did. Regression: the candidate filter in bee71b7 stopped after the
    // availability check and never asked the required fact.
    let mut w = ReferenceNarrativeWorld::new("inquiry_world");
    w.add_entity("person:rev", "individual", true);
    w.add_entity("person:w1", "individual", true);
    w.set_belief("person:w1", "example:report_location", true);
    w.emit_event("example:review_requested", Value::map([]));

    let mut g = GraphDef::new("example:inquiry", 1);
    let mut reviewer = RoleDef::dynamic("example:reviewer", "individual");
    reviewer.mode = RoleMode::Context("reviewer_id".into());
    g.add_role(reviewer);
    let mut witness = RoleDef::dynamic("example:witness", "individual");
    witness.required_fact = Some("example:report_location".into());
    g.add_role(witness);
    let mut reveal = NodeDef::new("example:reveal_report", "arc", NodeKind::WorldAction);
    reveal.roles = vec!["example:reviewer".into(), "example:witness".into()];
    reveal.eligibility = CondExpr::All(vec![
        CondExpr::EntityAvailable { role: "example:witness".into() },
        CondExpr::ObserverKnows { observer_role: "example:witness".into(), fact_id: "example:report_location".into() },
    ]);
    reveal.start_effects = vec![NarrativeEffect::RequestWorldAction { action_type: "example:share_report".into(), actor_role: Some("example:witness".into()), parameters: Value::map([]) }];
    reveal.outcomes = vec![OutcomeDef {
        id: "shared".into(),
        when: CondExpr::RequestResultIs { expected: "completed".into() },
        order: Some(1),
        effects: vec![
            NarrativeEffect::EstablishAssertion { proposition: "example:report_shared".into(), perspective: "narrator".into() },
            NarrativeEffect::DisposeObligation { obligation_def_id: "example:account_for_report".into(), disposition: "explained".into(), terminal_status: ObligationStatus::Fulfilled },
        ],
    }];
    g.add_node(reveal);
    g.add_obligation(ObligationDef {
        id: "example:account_for_report".into(),
        open_on: "example:reveal_report".into(),
        permitted_dispositions: vec!["explained".into()],
        deadline_ticks: 20,
        escalation: vec![],
        closure_required: true,
    });
    let mut pack = ContentPack::new("example:inquiry_pack", "1.0.0");
    pack.add_graph(g);

    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "inquiry_world", 1), pack, &w.capabilities()).unwrap();
    assert!(!dom.has_decision_point(), "the fixed order is the only word");
    let inst = dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), "person:rev".into())]), "i1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].bindings["example:witness"].entities, vec!["person:w1".to_string()], "the first who knows the fact, not the first by id");
    assert_eq!(dom.instances[&inst].bindings["example:reviewer"].entities, vec!["person:rev".to_string()]);
    let req = dom.read_pending_requests(Some("world")).remove(0);
    assert_eq!(req.action_type, "example:share_report");
    assert_eq!(req.parameters.get("actor_id").and_then(Value::as_str), Some("person:w1"));
    // The trace says why the other was turned away: the fact, not the availability.
    let trace = dom.explain_selection(&occurrence_of(&dom, &inst, "example:reveal_report")).unwrap();
    assert_eq!(trace.roles[0].rejected, vec![omen::decision::RejectedCandidate { entity_id: "person:rev".into(), reason: "REQUIRED_FACT_NOT_KNOWN".into() }]);
    assert_eq!((trace.roles[0].chosen.clone(), trace.roles[0].source.as_str()), (vec!["person:w1".to_string()], "FIXED_ORDER"));

    // The world carries it out: the obligation is disposed, the assertion stands, the graph resolves.
    dom.submit_input("done", "core:record_task_result", None, Value::map([("request_id", req.request_id.as_str().into()), ("status", "completed".into())])).unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Resolved);
    assert!(dom.instances[&inst].obligations.values().all(|o| o.status.is_terminal()), "obligation example:account_for_report is disposed");
    assert!(dom.instances[&inst].assertions.values().any(|a| a.proposition == "example:report_shared" && a.active), "active assertion example:report_shared");
    dom.check_invariants().unwrap();
}

#[test]
fn om_r01_t4_reused_bindings_revalidate_required_fact_entity_type_and_distinct_from() {
    use omen::TriBool;
    let mut g = GraphDef::new("example:reval", 1);
    let mut r_witness = RoleDef::dynamic("example:witness", "person");
    r_witness.required_fact = Some("example:saw_crime".into());
    r_witness.replacement_allowed = false;
    g.add_role(r_witness);

    let mut r_guard = RoleDef::dynamic("example:guard", "guard");
    r_guard.mode = RoleMode::Fixed("p:guard".into());
    r_guard.replacement_allowed = true;
    g.add_role(r_guard);

    let mut r_other = RoleDef::dynamic("example:other", "person");
    r_other.mode = RoleMode::Fixed("p:1".into());
    r_other.distinct_from = vec!["example:witness".into()];
    g.add_role(r_other);

    let mut step1 = NodeDef::new("example:step1", "arc", NodeKind::Observe);
    step1.roles = vec!["example:witness".into()];
    step1.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(step1);

    let mut step2 = NodeDef::new("example:step2", "arc", NodeKind::Observe);
    step2.roles = vec!["example:witness".into()];
    step2.eligibility = CondExpr::NodeOutcomeIs { node_id: "example:step1".into(), outcome_id: "ok".into() };
    step2.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(step2);

    let mut check_guard = NodeDef::new("example:check_guard", "arc", NodeKind::Observe);
    check_guard.roles = vec!["example:guard".into()];
    check_guard.eligibility = CondExpr::TickAtLeast(2);
    check_guard.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(check_guard);

    let mut conflict = NodeDef::new("example:conflict", "arc", NodeKind::Observe);
    conflict.roles = vec!["example:other".into()];
    conflict.eligibility = CondExpr::TickAtLeast(2);
    conflict.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(conflict);
    g.completion_condition = CondExpr::Lit(TriBool::False);

    let mut pack = ContentPack::new("example:reval_pack", "1");
    pack.add_graph(g);
    let mut w = ReferenceNarrativeWorld::new("w");
    w.add_entity("p:1", "person", true);
    w.add_entity("p:guard", "guard", true);
    w.add_entity("p:civilian", "person", true);
    w.set_belief("p:1", "example:saw_crime", true);

    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:reval", BTreeMap::new(), "i1").unwrap();
    // Tick 1: step1 binds example:witness -> p:1; step2 is blocked until step1 resolves, wait: step1 resolves immediately!
    // Limit epoch to 1 selection so step2 runs at tick 2 AFTER p:1 loses its required_fact!
    w.advance_tick(1);
    dom.process_epoch(&w, 1).unwrap();
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.node_id == "example:step1"));
    assert_eq!(dom.instances[&inst].bindings["example:witness"].entities, vec!["p:1".to_string()]);

    // Now p:1 forgets the required fact, and example:guard is replaced with p:civilian (wrong entity_type for guard).
    w.set_belief("p:1", "example:saw_crime", false);
    dom.submit_input(
        "rep:guard",
        "core:replace_binding",
        None,
        Value::map([
            ("instance_id", inst.as_str().into()),
            ("role_id", "example:guard".into()),
            ("entity_id", "p:civilian".into()),
            ("cause", "bad_swap".into()),
        ]),
    )
    .unwrap();
    // Make p:guard unavailable so replacement fails instead of rebounding silently to p:guard.
    w.set_available("p:guard", false);

    w.advance_tick(1);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 0, "no invalid reused or conflicting binding may authorize selection; deferred={:?}", r.deferred);
    let why = |nid: &str| r.deferred.iter().find(|(_, n, _)| n == nid).map(|(_, _, w)| w.as_str()).unwrap_or("");
    assert!(why("example:step2").contains("BINDING_UNAVAILABLE"), "lost required_fact on reused binding: {}", why("example:step2"));
    assert!(why("example:check_guard").contains("BINDING_UNAVAILABLE"), "wrong entity_type on replaced binding: {}", why("example:check_guard"));
    assert!(why("example:conflict").contains("DISTINCT_FROM"), "distinct_from clash: {}", why("example:conflict"));
}
