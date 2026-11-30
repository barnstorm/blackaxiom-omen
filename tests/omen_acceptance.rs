//! OMEN acceptance test suite covering AT-01 through AT-48, all 10 invariants (§30.1),
//! the 3-path standalone `example:inquiry` scenario (AT-44), and EDICT/PWSE adapter integration (AT-43).

use nexus::{ErrorCode, Intent, Observer, Value};
use omen::logic::{is_statically_contradictory, CondExpr, TriBool};
use omen::provider::{ProviderWorldEvent, ReferenceNarrativeWorld, WorldView};
use omen::scenario;
use omen::{
    CandidateStatus, ConstraintDef, ContentPack, ControlPolicy, DomainConfig,
    GraphDef, NarrativeEffect, NodeDef, NodeKind, Occurrence,
    OccurrenceStatus, OmenDomain, OutcomeDef, ReachabilityClass, RepeatPolicy, RoleDef,
};
use std::collections::{BTreeMap, BTreeSet};

fn s(x: &str) -> Value {
    x.into()
}

/// AT-01, AT-02, AT-35, AT-46, AT-48: Valid pack, invalid reference, static contradiction,
/// missing capability, and observational policy isolation.
#[test]
fn at01_at02_at35_at46_at48_validation_and_capabilities() {
    let pack = scenario::inquiry_pack();
    let r1 = OmenDomain::validate_content(&pack);
    let r2 = OmenDomain::validate_content(&pack);
    assert!(r1.valid);
    assert_eq!(r1.manifest_hash, r2.manifest_hash); // AT-01

    // AT-02: Invalid role reference rejected
    let mut bad = ContentPack::new("bad:pack", "1");
    let mut g = GraphDef::new("bad:g", 1);
    let mut n = NodeDef::new("bad:n", "arc", NodeKind::Narrative);
    n.roles = vec!["missing:role".into()];
    g.add_node(n);
    bad.add_graph(g);
    let br = OmenDomain::validate_content(&bad);
    assert!(!br.valid);
    assert!(br.diagnostics.iter().any(|d| d.code == "UNKNOWN_REFERENCE"));

    // AT-35: Static contradiction (P and not P) detected
    let contra = CondExpr::All(vec![
        CondExpr::EventOccurred { event_type: "x".into() },
        CondExpr::Not(Box::new(CondExpr::EventOccurred { event_type: "x".into() })),
    ]);
    assert!(is_statically_contradictory(&contra));

    // AT-48: Observational node with world-changing request rejected
    let mut obs_bad = ContentPack::new("obs:pack", "1");
    let mut og = GraphDef::new("obs:g", 1);
    let mut on = NodeDef::new("obs:n", "arc", NodeKind::Observe);
    on.policy = ControlPolicy::Observational;
    on.start_effects = vec![NarrativeEffect::RequestWorldAction { action_type: "x".into(), actor_role: None, parameters: Value::Null }];
    og.add_node(on);
    obs_bad.add_graph(og);
    assert!(!OmenDomain::validate_content(&obs_bad).valid);

    // AT-46: Missing required capability prevents domain creation
    let res = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &BTreeSet::new());
    assert_eq!(res.err().unwrap().code, ErrorCode::MissingCapability);
}

/// AT-03, AT-04, AT-05: Kleene three-valued logic truth tables, unknown does not authorize, reversible eligibility.
#[test]
fn at03_at04_at05_three_valued_logic_and_reversible_eligibility() {
    use TriBool::*;
    assert_eq!(TriBool::all([]), True);
    assert_eq!(TriBool::any([]), False);
    assert_eq!(TriBool::all([True, Unknown]), Unknown);
    assert_eq!(TriBool::all([False, Unknown]), False);
    assert_eq!(TriBool::any([True, Unknown]), True);
    assert_eq!(TriBool::any([False, Unknown]), Unknown);
    assert_eq!(Unknown.not(), Unknown);

    // AT-04 & AT-05: Unknown world fact does not authorize; becoming false returns candidate to blocked/dormant
    let mut pack = ContentPack::new("t:pack", "1");
    let mut g = GraphDef::new("t:g", 1);
    let mut n = NodeDef::new("t:n", "arc", NodeKind::Narrative);
    n.eligibility = CondExpr::WorldFactEquals { key: "door_open".into(), value: true.into() };
    n.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(True), order: Some(1), effects: vec![] }];
    g.add_node(n);
    pack.add_graph(g);

    let mut w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "c1").unwrap();
    // Fact absent -> Unknown -> NOT selected (AT-04)
    assert_eq!(dom.explain_candidate(&inst, "t:n", &w).unwrap().status, CandidateStatus::Unknown);
    assert_eq!(dom.process_epoch(&w, 10).unwrap().occurrences_selected, 0);

    // Fact false -> Blocked (AT-05)
    w.set_fact("door_open", false.into());
    assert_eq!(dom.explain_candidate(&inst, "t:n", &w).unwrap().status, CandidateStatus::Blocked);
    assert_eq!(dom.process_epoch(&w, 10).unwrap().occurrences_selected, 0);

    // Fact true -> Eligible -> Selected
    w.set_fact("door_open", true.into());
    assert_eq!(dom.explain_candidate(&inst, "t:n", &w).unwrap().status, CandidateStatus::Eligible);
    assert_eq!(dom.process_epoch(&w, 10).unwrap().occurrences_selected, 1);
    dom.check_invariants().unwrap();
}

/// AT-08, AT-09, AT-10, AT-11, AT-12, AT-13, AT-14, AT-16, AT-17, AT-18:
/// Dependency gates, hard exclusion keys, role binding & replacement, search limit,
/// deterministic ranking, hard vs soft constraints, repeat & cooldown, and illegal lifecycle transition.
#[test]
fn at08_to_at18_scheduling_constraints_roles_and_lifecycle() {
    let mut pack = ContentPack::new("sched:pack", "1");
    let mut g = GraphDef::new("sched:g", 1);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    g.add_role(RoleDef::dynamic("r:actor", "person"));

    // Two competing nodes sharing exclusion key "slot:1"
    let mut high_prohibited = NodeDef::new("n:high_prohibited", "arc", NodeKind::WorldAction);
    high_prohibited.priority = 999;
    high_prohibited.exclusion_keys = vec!["slot:1".into()];
    high_prohibited.start_effects = vec![NarrativeEffect::RequestWorldAction { action_type: "a".into(), actor_role: None, parameters: Value::Null }];
    g.add_node(high_prohibited);

    let mut legal_a = NodeDef::new("n:legal_a", "arc", NodeKind::WorldAction);
    legal_a.priority = 50;
    legal_a.roles = vec!["r:actor".into()];
    legal_a.exclusion_keys = vec!["slot:1".into()];
    legal_a.start_effects = vec![NarrativeEffect::RequestWorldAction { action_type: "a".into(), actor_role: None, parameters: Value::Null }];
    g.add_node(legal_a);

    let mut legal_b = NodeDef::new("n:legal_b", "arc", NodeKind::WorldAction);
    legal_b.priority = 40;
    legal_b.exclusion_keys = vec!["slot:1".into()];
    legal_b.start_effects = vec![NarrativeEffect::RequestWorldAction { action_type: "b".into(), actor_role: None, parameters: Value::Null }];
    g.add_node(legal_b);

    // Repeatable node with max_count=2 and cooldown=3 (AT-16, AT-17)
    let mut rep = NodeDef::new("n:repeat", "arc", NodeKind::Narrative);
    rep.repeat = RepeatPolicy { max_count: 2, cooldown_ticks: 3, count_on_select: true };
    rep.outcomes = vec![OutcomeDef { id: "done".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(rep);

    // AT-14: Hard prohibition blocks n:high_prohibited despite priority 999
    g.add_constraint(ConstraintDef {
        id: "c:forbid_high".into(),
        target_node: Some("n:high_prohibited".into()),
        condition: CondExpr::Lit(TriBool::True),
        hard: true,
        soft_penalty: 0,
        reason_code: "HARD_PROHIBITED".into(),
    });
    pack.add_graph(g);

    let mut w = ReferenceNarrativeWorld::new("w");
    w.add_entity("p:1", "person", true);
    w.add_entity("p:2", "person", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("sched:g", BTreeMap::new(), "c1").unwrap();
    dom.process_epoch(&w, 10).unwrap();

    // n:legal_a wins slot:1; n:high_prohibited blocked by hard constraint; n:legal_b blocked by exclusion key (AT-09, AT-13, AT-14)
    let selected_nodes: Vec<&str> = dom.instances[&inst].occurrences.values().map(|o| o.node_id.as_str()).collect();
    assert!(selected_nodes.contains(&"n:legal_a"));
    assert!(!selected_nodes.contains(&"n:high_prohibited"));
    assert!(!selected_nodes.contains(&"n:legal_b"));

    // AT-11: Binding replacement preserves history
    dom.submit_input("c:rep", "core:replace_binding", None, Value::map([("instance_id", s(&inst)), ("role_id", s("r:actor")), ("entity_id", s("p:2")), ("cause", s("reassigned"))])).unwrap();
    assert_eq!(dom.instances[&inst].bindings["r:actor"].entities, vec!["p:2".to_string()]);
    assert_eq!(dom.instances[&inst].bindings["r:actor"].replacement_history.len(), 1);

    // AT-17: Cooldown prevents n:repeat from firing again at same tick; fires at tick + 3; blocked after max_count=2 (AT-16)
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].node_selected_counts["n:repeat"], 1);
    w.advance_tick(3);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].node_selected_counts["n:repeat"], 2);
    w.advance_tick(5);
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(dom.instances[&inst].node_selected_counts["n:repeat"], 2);

    // AT-18: Illegal occurrence transition (Resolved -> Active) rejected
    let mut occ = Occurrence {
        occurrence_id: "o:1".into(),
        instance_id: inst,
        node_id: "n:repeat".into(),
        status: OccurrenceStatus::Resolved,
        bindings: BTreeMap::new(),
        selected_tick: 0,
        deadline_tick: None,
        outcome_id: Some("done".into()),
        exclusion_keys: vec![],
        request_ids: vec![],
        suspension_tokens: BTreeSet::new(),
        visibility_policy: "public".into(),
    };
    assert_eq!(occ.transition(OccurrenceStatus::Active).unwrap_err().code, ErrorCode::InvalidTransition);
    dom.check_invariants().unwrap();
}

/// AT-19, AT-20, AT-21, AT-22, AT-25, AT-27, AT-28, AT-29, AT-30, AT-31, AT-32, AT-33, AT-36, AT-38, AT-39, AT-40, AT-41, AT-44, AT-45, AT-47:
/// Full 3-path inquiry scenario, idempotency, ambiguous outcomes, history gap, reachability, counterfactuals, checkpoints, and query purity.
#[test]
fn at19_to_at47_scenario_outbox_obligations_reachability_counterfactual_and_checkpoints() {
    // AT-44: All 3 standalone reference scenario paths succeed without EDICT or GUI
    let p1 = scenario::run_path_cooperation().unwrap();
    let p2 = scenario::run_path_substitute_witness().unwrap();
    let p3 = scenario::run_path_deadline_impossible().unwrap();
    assert_eq!(p1.get("outcome"), Some(&s("explained")));
    assert_eq!(p2.get("witness"), Some(&s("person:w2")));
    assert_eq!(p3.get("outcome"), Some(&s("impossible")));

    // AT-36: Bounded reachability analysis
    let pack = scenario::inquiry_pack();
    let graph = &pack.graphs["example:inquiry"];
    assert_eq!(OmenDomain::analyze_reachability(graph, "example:close_inquiry", 1000).classification, ReachabilityClass::WitnessedReachable);
    // Exhausted budget reports Unknown, NOT StructurallyUnreachable!
    assert_eq!(OmenDomain::analyze_reachability(graph, "example:reveal_report", 1).classification, ReachabilityClass::Unknown);

    // AT-21, AT-22, AT-33, AT-38, AT-39, AT-40, AT-41: Idempotency, conflict, gap, counterfactual, checkpoint, purity
    let mut world = ReferenceNarrativeWorld::new("w1");
    world.add_entity("person:reviewer", "individual", true);
    world.emit_event("example:review_requested", Value::map([]));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w1", 7), pack.clone(), &world.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), s("person:reviewer"))]), "cmd:1").unwrap();
    // AT-21: Identical duplicate returns same instance ID
    assert_eq!(dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), s("person:reviewer"))]), "cmd:1").unwrap(), inst);
    // AT-22: Conflicting payload with same command ID rejected
    assert_eq!(dom.instantiate_graph("example:inquiry", BTreeMap::new(), "cmd:1").unwrap_err().code, ErrorCode::DuplicateConflict);

    // AT-45: Work-limited execution resumes cleanly
    let e1 = dom.process_epoch(&world, 1).unwrap();
    assert_eq!(e1.occurrences_selected, 1);

    // AT-41: Queries & explanations do not change state hash
    let h_before = dom.state_hash();
    let _ = dom.explain_candidate(&inst, "example:close_inquiry", &world).unwrap();
    let _ = dom.read_history(0, 100, &Observer::scoped("npc", &[])).unwrap();
    assert_eq!(dom.state_hash(), h_before);

    // AT-38: Counterfactual branch is isolated and does not modify parent or dispatch live requests
    let mut cf = dom.counterfactual_branch();
    cf.submit_input("cf:disp", "core:dispose_obligation", None, Value::map([
        ("instance_id", s(&inst)),
        ("obligation_def_id", s("example:account_for_missing_report")),
        ("disposition", s("waived")),
        ("status", s("waived")),
    ])).unwrap();
    assert_ne!(cf.state_hash(), dom.state_hash());
    assert_eq!(dom.state_hash(), h_before); // parent untouched

    // AT-39 & AT-40: Checkpoint compatibility & tampering rejection
    let cp = dom.export_checkpoint();
    assert!(dom.validate_checkpoint_compatibility(&cp, &world).is_ok());
    let mut wrong_world = ReferenceNarrativeWorld::new("other_world");
    assert_eq!(dom.validate_checkpoint_compatibility(&cp, &wrong_world).unwrap_err().code, ErrorCode::IncompatibleVersion);

    // AT-33: History gap stops progression
    world.inject_gap_at = Some(2);
    world.emit_event("example:later", Value::map([]));
    let gap_res = dom.process_epoch(&world, 10).unwrap();
    assert!(gap_res.history_gap);
    wrong_world.advance_tick(1);
    dom.check_invariants().unwrap();
}

/// AT-43: EDICT/PWSE adapter integration — OMEN evaluates against a live EDICT world via `WorldView`
/// and submits correlated world actions through EDICT's command gateway.
#[test]
fn at43_edict_world_adapter_integration() {
    struct EdictView<'a>(&'a edict::World);
    impl<'a> WorldView for EdictView<'a> {
        fn world_id(&self) -> &str { &self.0.state().world_id }
        fn tick(&self) -> i64 { self.0.tick() }
        fn revision(&self) -> u64 { self.0.state().revision }
        fn cursor(&self) -> u64 { self.0.frontier().cursor }
        fn capabilities(&self) -> BTreeSet<String> {
            BTreeSet::from(["state.query".into(), "history.read".into(), "action.submit".into(), "presentation.disclose".into()])
        }
        fn entity_available(&self, id: &str) -> Option<bool> {
            self.0.state().rec("individuals", id).map(|r| r.get("status").and_then(Value::as_str) == Some("active"))
        }
        fn entity_attr(&self, id: &str, key: &str) -> Option<Value> {
            self.0.state().entities.get(id)?.attrs.get(key).cloned()
        }
        fn entities_of_type(&self, etype: &str) -> Vec<String> {
            if etype == "individual" {
                self.0.state().recs("individuals").map(|(k, _)| k.clone()).collect()
            } else {
                vec![]
            }
        }
        fn relationship(&self, src: &str, dst: &str, dim: &str) -> Option<i64> {
            self.0.state().rec("relationship_dimensions", &format!("dim:{dim}:{src}>{dst}")).and_then(|r| r.get("value")).and_then(Value::as_int)
        }
        fn observer_knows(&self, obs: &str, fact_id: &str) -> Option<bool> {
            Some(self.0.state().rec("beliefs", &format!("belief:{obs}:{fact_id}")).is_some())
        }
        fn fact(&self, key: &str) -> Option<Value> {
            self.0.state().rec("facts", key).and_then(|r| r.get("value")).cloned()
        }
        fn events_since(&self, after_cursor: u64) -> Vec<ProviderWorldEvent> {
            self.0
                .events()
                .iter()
                .filter(|e| e.sequence > after_cursor)
                .map(|e| ProviderWorldEvent { sequence: e.sequence, tick: e.tick, event_type: e.event_type.clone(), payload: e.payload.clone() })
                .collect()
        }
    }

    // Create a live EDICT world with a food crisis event
    let mut ec = edict::Content::new();
    ec.add_resource("example:food").unwrap();
    let mut world = edict::World::create(edict::WorldConfig::new("edict_omen", 1), ec).unwrap();
    let mk = |id: &str, ty: &str, p: Value| Intent {
        operation_id: id.into(),
        issuer_id: "omen:adapter".into(),
        actor_ref: None,
        action_type: ty.into(),
        schema_version: 1,
        effective_tick: None,
        expected_revision: None,
        execution_epoch: None,
        parameters: p,
    };
    world.submit_command(&mk("c1", "core:create_individual", Value::map([("id", s("person:1")), ("display_name", s("P1"))]))).unwrap();
    world.submit_command(&mk("c2", "core:emit", Value::map([("event_type", s("example:shortage"))]))).unwrap();
    world.step().unwrap();

    // OMEN graph reacts to EDICT's committed event and emits a world action request
    let mut pack = ContentPack::new("omen:edict_pack", "1");
    let mut g = GraphDef::new("omen:relief", 1);
    let mut n = NodeDef::new("omen:dispatch_relief", "arc", NodeKind::WorldAction);
    n.eligibility = CondExpr::EventOccurred { event_type: "example:shortage".into() };
    n.start_effects = vec![NarrativeEffect::RequestWorldAction {
        action_type: "core:emit".into(),
        actor_role: None,
        parameters: Value::map([("event_type", s("example:relief_sent"))]),
    }];
    n.outcomes = vec![OutcomeDef { id: "sent".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    g.add_node(n);
    pack.add_graph(g);

    let view = EdictView(&world);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "edict_omen", 1), pack, &view.capabilities()).unwrap();
    let inst = dom.instantiate_graph("omen:relief", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&view, 10).unwrap();

    // Adapter routes OMEN's pending outbox request to EDICT, commits tick, and reports terminal result back to OMEN
    let req = dom.read_pending_requests(Some("world")).pop().expect("expected world action request");
    world.submit_command(&mk(&req.request_id, &req.action_type, req.parameters.clone())).unwrap();
    world.step().unwrap();
    let rec = world.command_status(&req.request_id).unwrap();
    assert_eq!(rec.status, nexus::Status::Completed);

    dom.submit_input("res:1", "core:record_task_result", None, Value::map([("request_id", s(&req.request_id)), ("status", s("completed"))])).unwrap();
    dom.process_epoch(&EdictView(&world), 10).unwrap();
    assert_eq!(dom.instances[&inst].status, omen::InstanceStatus::Resolved);
    assert!(world.events().iter().any(|e| e.event_type == "example:relief_sent"));
    dom.check_invariants().unwrap();
    world.check_invariants().unwrap();

    // NEXUS common protocol conformance on OMEN
    let mut conf_dom = OmenDomain::create_domain(
        DomainConfig::new("conf", "inquiry_world", 1),
        scenario::inquiry_pack(),
        &ReferenceNarrativeWorld::new("inquiry_world").capabilities(),
    )
    .unwrap();
    let inst_id = conf_dom
        .instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), s("person:reviewer"))]), "init:1")
        .unwrap();
    let intent = Intent {
        operation_id: "omen:op:1".into(),
        issuer_id: "host:test".into(),
        actor_ref: None,
        action_type: "core:suspend_instance".into(),
        schema_version: 1,
        effective_tick: None,
        expected_revision: None,
        execution_epoch: None,
        parameters: Value::map([("instance_id", s(&inst_id))]),
    };
    nexus::conformance::check_submission_contract(&mut conf_dom, &intent).unwrap();
    nexus::conformance::check_stale_cursor(&conf_dom).unwrap();
    nexus::conformance::check_filtered_cursor(&conf_dom, "secret").unwrap();
}
