//! OM-02.T2, spec 17: "An expired deadline shall trigger escalation or a declared disposition; it shall not
//! silently close an obligation." The deadline of an open obligation is read in every epoch (spec 19.1 step 5:
//! "Process due deadlines, suspensions, and obligation escalations"). The content is loaded from data, as a host
//! or an authoring tool supplies it.

use nexus::Value;
use omen::{ContentPack, DomainConfig, InstanceStatus, ObligationRecord, ObligationStatus, OmenDomain, ReferenceNarrativeWorld};
use std::collections::BTreeMap;

fn graph(json: &str) -> omen::GraphDef {
    omen::load::parse_graph_def("example:loan", &nexus::json::parse(json).unwrap()).unwrap()
}

fn pack(json: &str) -> ContentPack {
    let mut pack = ContentPack::new("example:loans", "1");
    pack.add_graph(graph(json));
    pack
}

/// A domain over the content, with no instance yet.
fn fresh(json: &str, world: &ReferenceNarrativeWorld) -> OmenDomain {
    OmenDomain::create_domain(DomainConfig::new("dom:loan", "world:loan", 1), pack(json), &world.capabilities).unwrap()
}

fn domain(json: &str) -> (ReferenceNarrativeWorld, OmenDomain, String) {
    let world = ReferenceNarrativeWorld::new("world:loan");
    let mut dom = fresh(json, &world);
    let instance = dom.instantiate_graph("example:loan", BTreeMap::new(), "start").unwrap();
    (world, dom, instance)
}

/// One tick and one epoch: the nodes selected.
fn tick(world: &mut ReferenceNarrativeWorld, dom: &mut OmenDomain) -> Vec<String> {
    world.advance_tick(1);
    let before = dom.journal.len();
    dom.process_epoch(world, 16).unwrap();
    dom.journal[before..].iter().filter(|e| e.event_type == "node.selected").map(|e| e.node_id.clone().unwrap()).collect()
}

fn debt(dom: &OmenDomain, instance: &str) -> ObligationRecord {
    let obligations = &dom.instances[instance].obligations;
    assert_eq!(obligations.len(), 1);
    obligations.values().next().unwrap().clone()
}

fn events<'a>(dom: &'a OmenDomain, event_type: &str) -> Vec<&'a omen::NarrativeEvent> {
    dom.journal.iter().filter(|e| e.event_type == event_type).collect()
}

/// Lent at tick 1, due three ticks later, and the content says what the deadline does: the debt lapses, broken.
const LAPSES: &str = r#"{
  "nodes": [
    {"id": "example:lend", "kind": "narrative", "outcomes": [{"id": "ok", "order": 1}]},
    {"id": "example:mourn", "kind": "narrative",
     "eligibility": {"op": "obligation_is", "obligation": "example:debt", "status": "broken"},
     "outcomes": [{"id": "ok", "order": 1}]}
  ],
  "obligations": [
    {"id": "example:debt", "open_on": "example:lend", "permitted_dispositions": ["repaid", "lapsed"],
     "deadline_ticks": 3, "deadline_disposition": {"disposition": "lapsed", "status": "broken"},
     "closure_required": true}
  ],
  "completion_condition": {"op": "outcome_is", "node": "example:mourn", "outcome": "ok"}
}"#;

#[test]
fn an_obligation_past_its_deadline_takes_the_disposition_its_definition_declares() {
    let (mut world, mut dom, instance) = domain(LAPSES);
    assert_eq!(tick(&mut world, &mut dom), vec!["example:lend"], "tick 1");
    let opened = debt(&dom, &instance);
    assert_eq!((opened.status, opened.created_tick, opened.deadline_tick, opened.deadline_expired_tick), (ObligationStatus::Open, 1, 4, None));
    for t in 2..=3 {
        assert_eq!(tick(&mut world, &mut dom), Vec::<String>::new(), "tick {t}: not due");
        assert_eq!(debt(&dom, &instance).status, ObligationStatus::Open, "tick {t}");
        assert!(events(&dom, "obligation.deadline_expired").is_empty(), "tick {t}");
    }

    // Tick 4: the deadline. The disposition is the declared one, its cause is the deadline, and the node that
    // waits for a broken debt is selected in the same epoch.
    assert_eq!(tick(&mut world, &mut dom), vec!["example:mourn"], "tick 4");
    let lapsed = debt(&dom, &instance);
    assert_eq!((lapsed.status, lapsed.disposition.as_deref(), lapsed.deadline_expired_tick), (ObligationStatus::Broken, Some("lapsed"), Some(4)));
    let expired = events(&dom, "obligation.deadline_expired");
    assert_eq!(expired.len(), 1);
    assert_eq!((expired[0].tick, expired[0].instance_id.as_str()), (4, instance.as_str()));
    assert_eq!(
        expired[0].payload,
        Value::map([("obligation_id", lapsed.obligation_id.as_str().into()), ("deadline_tick", 4.into()), ("disposition", "lapsed".into()), ("escalations", Value::List(vec![]))])
    );
    let disposed = events(&dom, "obligation.disposed");
    assert_eq!(disposed.len(), 1);
    assert_eq!(disposed[0].payload, Value::map([("obligation_id", lapsed.obligation_id.as_str().into()), ("disposition", "lapsed".into())]));
    assert_eq!(disposed[0].cause_event_refs, vec![expired[0].event_id.clone()], "the disposition's cause is the deadline (spec 17: \"Require a cause event ... for each disposition\")");
    assert!(expired[0].sequence < disposed[0].sequence);
    assert_eq!(dom.instances[&instance].status, InstanceStatus::Resolved, "the debt is disposed of and the graph is complete");

    // Once: later epochs add nothing.
    for _ in 5..=8 {
        tick(&mut world, &mut dom);
    }
    assert_eq!((events(&dom, "obligation.deadline_expired").len(), events(&dom, "obligation.disposed").len()), (1, 1));
    dom.check_invariants().unwrap();
}

/// No disposition is declared for the deadline: the escalation steps are what it triggers. One presses at two
/// ticks, one opens a gate at the deadline itself.
const PRESSED: &str = r#"{
  "nodes": [
    {"id": "example:lend", "kind": "narrative", "outcomes": [{"id": "ok", "order": 1}]},
    {"id": "example:collect", "kind": "narrative",
     "eligibility": {"op": "gate_active", "gate_id": "example:overdue"},
     "outcomes": [{"id": "ok", "order": 1}]}
  ],
  "obligations": [
    {"id": "example:debt", "open_on": "example:lend", "permitted_dispositions": ["repaid", "lapsed"],
     "deadline_ticks": 3,
     "escalation": [
       {"id": "press", "after_ticks": 2, "urgency_delta": 5, "target_node": "example:collect"},
       {"id": "overdue", "after_ticks": 3, "activate_gate": "example:overdue"}
     ],
     "closure_required": true}
  ],
  "completion_condition": {"op": "outcome_is", "node": "example:collect", "outcome": "ok"}
}"#;

#[test]
fn an_obligation_past_its_deadline_with_no_declared_disposition_escalates_and_is_never_silently_closed() {
    let (mut world, mut dom, instance) = domain(PRESSED);
    assert_eq!(tick(&mut world, &mut dom), vec!["example:lend"], "tick 1");
    assert_eq!(tick(&mut world, &mut dom), Vec::<String>::new(), "tick 2");
    // A domain restored from a checkpoint taken before the deadline meets the deadline as the original does.
    let checkpoint = dom.export_checkpoint();
    let mut restored = fresh(PRESSED, &world);
    restored.restore_checkpoint(&checkpoint).unwrap();
    let mut world_of_restored = world.clone();

    assert_eq!(tick(&mut world, &mut dom), Vec::<String>::new(), "tick 3: pressed, not yet due");
    assert_eq!(events(&dom, "obligation.escalated").len(), 1);
    assert!(events(&dom, "obligation.deadline_expired").is_empty());

    assert_eq!(tick(&mut world, &mut dom), vec!["example:collect"], "tick 4: the deadline opens the gate");
    let overdue = debt(&dom, &instance);
    assert_eq!((overdue.status, overdue.disposition.clone(), overdue.deadline_expired_tick), (ObligationStatus::Open, None, Some(4)), "expired, and open");
    let expired = events(&dom, "obligation.deadline_expired");
    assert_eq!(expired.len(), 1);
    assert_eq!(
        expired[0].payload,
        Value::map([
            ("obligation_id", overdue.obligation_id.as_str().into()),
            ("deadline_tick", 4.into()),
            ("disposition", Value::Null),
            ("escalations", Value::List(vec!["overdue".into(), "press".into()])),
        ]),
        "the event says what the deadline triggered: the escalation steps applied by then"
    );
    let escalated: Vec<&str> = events(&dom, "obligation.escalated").iter().map(|e| e.payload.get("step").and_then(Value::as_str).unwrap()).collect();
    assert_eq!(escalated, vec!["press", "overdue"]);
    assert!(events(&dom, "obligation.disposed").is_empty(), "nothing disposed of it");
    assert_eq!(dom.instances[&instance].status, InstanceStatus::Running, "the completion condition holds and the open debt keeps the graph from completing");

    // The restored domain, driven over the same ticks, is where the original is.
    for _ in 3..=4 {
        tick(&mut world_of_restored, &mut restored);
    }
    assert_eq!(restored.state_hash(), dom.state_hash(), "a restore before the deadline changes nothing");
    assert_eq!(restored.journal, dom.journal);

    // It stays open and expired for as long as nobody disposes of it; the deadline is recorded once, also by a
    // domain restored after it.
    for _ in 5..=6 {
        tick(&mut world, &mut dom);
    }
    let checkpoint = dom.export_checkpoint();
    let mut later = fresh(PRESSED, &world);
    later.restore_checkpoint(&checkpoint).unwrap();
    assert_eq!(debt(&later, &instance), debt(&dom, &instance), "the record of the expiry is in the checkpoint");
    world.advance_tick(1);
    for d in [&mut dom, &mut later] {
        d.process_epoch(&world, 16).unwrap();
        assert_eq!(events(d, "obligation.deadline_expired").len(), 1);
        assert_eq!(debt(d, &instance).status, ObligationStatus::Open);
        assert_eq!(d.instances[&instance].status, InstanceStatus::Running);
    }
    assert_eq!(later.state_hash(), dom.state_hash());

    // An authorised disposition closes it, and the graph completes.
    dom.submit_input(
        "host:repaid",
        "core:dispose_obligation",
        None,
        Value::map([("instance_id", instance.as_str().into()), ("obligation_def_id", "example:debt".into()), ("disposition", "repaid".into()), ("status", "fulfilled".into())]),
    )
    .unwrap();
    tick(&mut world, &mut dom);
    assert_eq!(debt(&dom, &instance).status, ObligationStatus::Fulfilled);
    assert_eq!(dom.instances[&instance].status, InstanceStatus::Resolved);
    assert_eq!(events(&dom, "obligation.deadline_expired").len(), 1);
}

#[test]
fn an_obligation_disposed_of_before_its_deadline_has_no_deadline() {
    let (mut world, mut dom, instance) = domain(LAPSES);
    tick(&mut world, &mut dom);
    dom.submit_input(
        "host:repaid",
        "core:dispose_obligation",
        None,
        Value::map([("instance_id", instance.as_str().into()), ("obligation_def_id", "example:debt".into()), ("disposition", "repaid".into()), ("status", "fulfilled".into())]),
    )
    .unwrap();
    for _ in 2..=8 {
        assert_eq!(tick(&mut world, &mut dom), Vec::<String>::new());
    }
    let repaid = debt(&dom, &instance);
    assert_eq!((repaid.status, repaid.disposition.as_deref(), repaid.deadline_expired_tick), (ObligationStatus::Fulfilled, Some("repaid"), None));
    assert!(events(&dom, "obligation.deadline_expired").is_empty());
    assert_eq!(events(&dom, "obligation.disposed").len(), 1);
}

/// Nothing is declared for the deadline, neither a disposition nor an escalation step due by then. The validator
/// reports it (spec 17: "An expired deadline shall trigger escalation or a declared disposition"; 25.1 step 9), as
/// a warning or as an error by the configured rule. Run anyway, the engine still does not close the obligation: it
/// records the deadline, the obligation stays open and the graph cannot complete.
const NOTHING_DECLARED: &str = r#"{
  "nodes": [{"id": "example:lend", "kind": "narrative", "outcomes": [{"id": "ok", "order": 1}]}],
  "obligations": [
    {"id": "example:debt", "open_on": "example:lend", "permitted_dispositions": ["repaid"], "deadline_ticks": 2,
     "escalation": [{"id": "much_later", "after_ticks": 9, "activate_gate": "example:overdue"}],
     "closure_required": true}
  ],
  "completion_condition": {"op": "outcome_is", "node": "example:lend", "outcome": "ok"}
}"#;

#[test]
fn a_deadline_the_content_declares_nothing_for_is_reported_and_recorded_and_the_obligation_stays_open() {
    for content in [LAPSES, PRESSED] {
        let report = OmenDomain::validate_content(&pack(content));
        assert!(report.valid && report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }
    // The default rule: a warning at the obligation, and the content is valid.
    let report = OmenDomain::validate_content(&pack(NOTHING_DECLARED));
    let found: Vec<(&str, &str, &str)> = report.diagnostics.iter().map(|d| (d.definition_id.as_str(), d.severity.as_str(), d.code.as_str())).collect();
    assert_eq!(found, vec![("example:debt", "warning", "NOTHING_DECLARED")]);
    assert!(report.diagnostics[0].message.contains("deadline"), "{:?}", report.diagnostics[0]);
    assert!(report.valid);
    // Configured as an error: the content is invalid and a domain refuses it.
    let mut rules = omen::ValidationRules::default();
    rules.severities.insert("NOTHING_DECLARED".into(), "error".into());
    let report = OmenDomain::validate_content_with(&pack(NOTHING_DECLARED), &rules);
    assert_eq!(report.diagnostics.iter().map(|d| (d.severity.as_str(), d.code.as_str())).collect::<Vec<_>>(), vec![("error", "NOTHING_DECLARED")]);
    assert!(!report.valid);
    let world = ReferenceNarrativeWorld::new("world:loan");
    let mut cfg = DomainConfig::new("dom:loan", "world:loan", 1);
    cfg.validation = rules;
    let refused = OmenDomain::create_domain(cfg, pack(NOTHING_DECLARED), &world.capabilities).err().expect("refused by the configured rule");
    assert_eq!(refused.code, nexus::ErrorCode::InvalidSchema);
    assert!(refused.message.contains("example:debt"), "{}", refused.message);
    // An escalation step due exactly at the deadline is enough.
    let due_at_deadline = NOTHING_DECLARED.replace(r#""after_ticks": 9"#, r#""after_ticks": 2"#);
    assert!(OmenDomain::validate_content(&pack(&due_at_deadline)).diagnostics.is_empty());

    let (mut world, mut dom, instance) = domain(NOTHING_DECLARED);
    for _ in 1..=6 {
        tick(&mut world, &mut dom);
    }
    let open = debt(&dom, &instance);
    assert_eq!((open.status, open.deadline_tick, open.deadline_expired_tick), (ObligationStatus::Open, 3, Some(3)));
    let expired = events(&dom, "obligation.deadline_expired");
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].payload.get("disposition"), Some(&Value::Null));
    assert_eq!(expired[0].payload.get("escalations"), Some(&Value::List(vec![])));
    assert_eq!(dom.instances[&instance].status, InstanceStatus::Running, "never silently closed: the graph waits for a disposition");
}

#[test]
fn a_deadline_disposition_must_be_one_the_obligation_permits_and_must_end_it() {
    let with = |deadline_disposition: &str| {
        let json = LAPSES.replace(r#"{"disposition": "lapsed", "status": "broken"}"#, deadline_disposition);
        omen::load::parse_graph_def("example:loan", &nexus::json::parse(&json).unwrap())
    };
    // The loader: a disposition and a terminal status, both.
    for bad in [r#"{"status": "broken"}"#, r#"{"disposition": "lapsed"}"#, r#"{"disposition": "lapsed", "status": "open"}"#, r#"{"disposition": "lapsed", "status": "suspended"}"#, r#"{"disposition": "lapsed", "status": "gone"}"#, r#""lapsed""#] {
        let refused = with(bad).unwrap_err();
        assert_eq!(refused.code, nexus::ErrorCode::InvalidSchema, "{bad}: {}", refused.message);
    }
    for status in ["fulfilled", "broken", "waived", "invalidated"] {
        let g = with(&format!(r#"{{"disposition": "lapsed", "status": "{status}"}}"#)).unwrap();
        let declared = &g.deadline_dispositions["example:debt"];
        assert_eq!((declared.disposition.as_str(), declared.status.as_str()), ("lapsed", status));
    }

    // The validator: the disposition is one of the obligation's permitted dispositions, and the obligation exists.
    let mut pack = ContentPack::new("example:loans", "1");
    pack.add_graph(with(r#"{"disposition": "forgotten", "status": "broken"}"#).unwrap());
    let report = OmenDomain::validate_content(&pack);
    assert!(!report.valid);
    let errors: Vec<(&str, &str)> = report.diagnostics.iter().filter(|d| d.severity == "error").map(|d| (d.code.as_str(), d.definition_id.as_str())).collect();
    assert_eq!(errors, vec![("UNKNOWN_REFERENCE", "example:debt")]);
    let world = ReferenceNarrativeWorld::new("world:loan");
    let refused = OmenDomain::create_domain(DomainConfig::new("dom:loan", "world:loan", 1), pack, &world.capabilities).err().expect("the pack is refused");
    assert_eq!(refused.code, nexus::ErrorCode::InvalidSchema);

    let mut g = graph(LAPSES);
    g.deadline_dispositions.insert("example:no_such_obligation".into(), omen::DeadlineDisposition { disposition: "lapsed".into(), status: ObligationStatus::Broken });
    let mut pack = ContentPack::new("example:loans", "1");
    pack.add_graph(g);
    let report = OmenDomain::validate_content(&pack);
    assert_eq!(report.diagnostics.iter().map(|d| (d.code.as_str(), d.definition_id.as_str())).collect::<Vec<_>>(), vec![("UNKNOWN_REFERENCE", "example:no_such_obligation")]);

    // The declaration is part of the content a checkpoint is locked to.
    let (mut plain, mut declared) = (ContentPack::new("example:loans", "1"), ContentPack::new("example:loans", "1"));
    plain.add_graph(with("null").unwrap());
    declared.add_graph(graph(LAPSES));
    assert!(plain.graphs["example:loan"].deadline_dispositions.is_empty(), "null declares nothing");
    assert_ne!(plain.manifest_hash(), declared.manifest_hash());
}

#[test]
fn a_disposition_the_obligation_does_not_permit_is_refused_and_nothing_changes() {
    // Spec 17, 22.1 (tw 502): administrative disposal refuses both unpermitted dispositions and statuses that
    // contradict an authored disposition_states mapping, leaving state and journal unchanged.
    let g_json = r#"{
        "nodes": [{"id": "example:lend", "kind": "narrative", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}],
        "obligations": [{
            "id": "example:debt",
            "open_on": "example:lend",
            "permitted_dispositions": ["repaid", "lapsed"],
            "disposition_states": {"repaid": "fulfilled", "lapsed": "broken"},
            "deadline_ticks": 10,
            "closure_required": true
        }],
        "completion_condition": {"op": "all_obligations_disposed"}
    }"#;
    let (mut world, mut dom, inst) = domain(g_json);
    tick(&mut world, &mut dom);
    let before = dom.state_hash();
    let before_j = dom.journal.len();

    // 1. Unpermitted disposition refused PreconditionFailed.
    let err = dom.submit_input(
        "cmd:bad1",
        "core:dispose_obligation",
        None,
        Value::map([
            ("instance_id", inst.as_str().into()),
            ("obligation_def_id", "example:debt".into()),
            ("disposition", "forgiven".into()),
            ("status", "waived".into()),
        ]),
    ).unwrap_err();
    assert_eq!(err.code, nexus::ErrorCode::PreconditionFailed, "{err}");
    assert_eq!(dom.state_hash(), before);
    assert_eq!(dom.journal.len(), before_j);

    // 2. Permitted disposition mapped to wrong terminal status refused PreconditionFailed.
    let err = dom.submit_input(
        "cmd:bad2",
        "core:dispose_obligation",
        None,
        Value::map([
            ("instance_id", inst.as_str().into()),
            ("obligation_def_id", "example:debt".into()),
            ("disposition", "lapsed".into()),
            ("status", "fulfilled".into()),
        ]),
    ).unwrap_err();
    assert_eq!(err.code, nexus::ErrorCode::PreconditionFailed, "{err}");
    assert_eq!(dom.state_hash(), before);
    assert_eq!(dom.journal.len(), before_j);

    // 3. Mapped disposition + terminal status succeeds and lets the graph resolve.
    dom.submit_input(
        "cmd:ok",
        "core:dispose_obligation",
        None,
        Value::map([
            ("instance_id", inst.as_str().into()),
            ("obligation_def_id", "example:debt".into()),
            ("disposition", "lapsed".into()),
            ("status", "broken".into()),
        ]),
    ).unwrap();
    tick(&mut world, &mut dom);
    assert_eq!(debt(&dom, &inst).status, ObligationStatus::Broken);
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Resolved);
    dom.check_invariants().unwrap();
}

#[test]
fn obligation_records_carry_opening_event_id_relevant_bindings_and_resolution_conditions_auto_dispose() {
    // Spec 17 (tw 544): ObligationRecord keeps opening_event_id and relevant_bindings across save/restore,
    // and declared resolution_conditions automatically dispose open obligations when true.
    let g_json = r#"{
        "roles": [{"id": "example:borrower", "entity_type": "person", "mode": "fixed", "entity": "person:alice"}],
        "nodes": [
            {"id": "example:lend", "kind": "narrative", "roles": ["example:borrower"],
             "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
        ],
        "obligations": [{
            "id": "example:debt",
            "open_on": "example:lend",
            "permitted_dispositions": ["repaid", "lapsed"],
            "deadline_ticks": 10,
            "closure_required": true,
            "resolution_conditions": [
                {"disposition": "repaid", "status": "fulfilled",
                 "when": {"op": "fact_equals", "key": "example:loan_repaid", "value": true}}
            ]
        }],
        "completion_condition": {"op": "all_obligations_disposed"}
    }"#;
    let p = pack(g_json);
    let mut world = ReferenceNarrativeWorld::new("world:loan");
    world.add_entity("person:alice", "person", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:loan", "world:loan", 1), p.clone(), &world.capabilities).unwrap();
    let inst = dom.instantiate_graph("example:loan", BTreeMap::new(), "start").unwrap();
    tick(&mut world, &mut dom);

    let ob = debt(&dom, &inst).clone();
    let opened_ev = dom
        .journal
        .iter()
        .find(|e| e.event_type == "obligation.opened" && e.payload.get("obligation_id").and_then(Value::as_str) == Some(ob.obligation_id.as_str()))
        .expect("obligation.opened event");
    assert_eq!(ob.opening_event_id.as_deref(), Some(opened_ev.event_id.as_str()));
    assert_eq!(ob.relevant_bindings.get("example:borrower"), Some(&vec!["person:alice".to_string()]));

    // Survives save/restore.
    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("dom:loan", "world:loan", 1), p, &world.capabilities).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    let ob2 = debt(&restored, &inst);
    assert_eq!(ob2.opening_event_id.as_deref(), Some(opened_ev.event_id.as_str()));
    assert_eq!(ob2.relevant_bindings.get("example:borrower"), Some(&vec!["person:alice".to_string()]));

    // When resolution condition becomes true, obligation is automatically disposed and graph resolves!
    world.set_fact("example:loan_repaid", Value::Bool(true));
    tick(&mut world, &mut restored);
    let ob3 = debt(&restored, &inst);
    assert_eq!((ob3.status, ob3.disposition.as_deref()), (ObligationStatus::Fulfilled, Some("repaid")));
    assert_eq!(restored.instances[&inst].status, InstanceStatus::Resolved);
    restored.check_invariants().unwrap();
}
