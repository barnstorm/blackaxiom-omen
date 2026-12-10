//! OM-03.T1–T2: Contextual (instance-scoped and role-scoped) event conditions,
//! global event conditions, matched-event record persistence across checkpoint/restore; and what a committed event
//! leaves in an instance now that events are routed to the instances they can reach (OM-03.T3; spec 9.3).

use nexus::Value;
use omen::{
    CondExpr, ContentPack, DomainConfig, EventScope, GraphDef, NarrativeEffect, NodeDef, NodeKind,
    OmenDomain, OutcomeDef, ReferenceNarrativeWorld, RepeatPolicy, RepeatScope, RoleDef, RoleMode, TriBool,
};
use std::collections::BTreeMap;

fn role_scoped_graph() -> GraphDef {
    let mut g = GraphDef::new("example:witness_watch", 1);
    g.arcs.push("example:main".into());

    let mut witness = RoleDef::dynamic("example:witness", "person");
    witness.mode = RoleMode::Context("witness".into());
    witness.require_available = true;
    g.add_role(witness);

    let mut react = NodeDef::new("example:witness_reported", "example:main", NodeKind::Observe);
    react.roles = vec!["example:witness".into()];
    react.eligibility = CondExpr::EventMatched {
        event_type: "example:report_found".into(),
        scope: EventScope::Role,
        role_id: Some("example:witness".into()),
        payload_equals: BTreeMap::from([("severity".into(), Value::from("high"))]),
        consume: None,
    };
    react.outcomes.push(OutcomeDef {
        id: "noticed".into(),
        when: CondExpr::Lit(TriBool::True),
        order: Some(1),
        effects: vec![NarrativeEffect::EstablishAssertion {
            proposition: "example:witness_spoke".into(),
            perspective: "narrator".into(),
        }],
    });
    g.add_node(react);

    // Instance-scoped node matching any context entity of this instance
    let mut inst_react = NodeDef::new("example:case_alert", "example:main", NodeKind::Observe);
    inst_react.eligibility = CondExpr::EventMatched {
        event_type: "example:case_ping".into(),
        scope: EventScope::Instance,
        role_id: None,
        payload_equals: BTreeMap::new(),
        consume: None,
    };
    inst_react.outcomes.push(OutcomeDef {
        id: "pinged".into(),
        when: CondExpr::Lit(TriBool::True),
        order: Some(1),
        effects: vec![],
    });
    g.add_node(inst_react);

    g.completion_condition = CondExpr::Lit(TriBool::False);
    g
}

#[test]
fn an_instance_and_role_scoped_event_condition_matches_only_the_correct_context() {
    let mut world = ReferenceNarrativeWorld::new("world:evctx");
    world.add_entity("person:a", "person", true);
    world.add_entity("person:b", "person", true);

    let mut pack = ContentPack::new("example:evctx_pack", "1.0.0");
    pack.add_graph(role_scoped_graph());

    let mut dom = OmenDomain::create_domain(
        DomainConfig::new("dom:evctx", "world:evctx", 1),
        pack,
        &world.capabilities,
    )
    .expect("domain creates");

    let inst_a = dom
        .instantiate_graph(
            "example:witness_watch",
            BTreeMap::from([("witness".into(), Value::from("person:a"))]),
            "cmd:inst_a",
        )
        .expect("inst A");
    let inst_b = dom
        .instantiate_graph(
            "example:witness_watch",
            BTreeMap::from([("witness".into(), Value::from("person:b"))]),
            "cmd:inst_b",
        )
        .expect("inst B");

    // Wrong payload severity does not satisfy either instance.
    world.advance_tick(1);
    world.emit_event_with(
        "example:report_found",
        None,
        vec!["person:a".into()],
        Value::map([("severity", "low".into())]),
    );
    let ep1 = dom.process_epoch(&world, 16).expect("epoch 1");
    assert_eq!(ep1.occurrences_selected, 0);

    // Event about person:a with severity=high satisfies instance A only, NOT instance B.
    world.advance_tick(1);
    world.emit_event_with(
        "example:report_found",
        None,
        vec!["person:a".into()],
        Value::map([("severity", "high".into())]),
    );
    let ep2 = dom.process_epoch(&world, 16).expect("epoch 2");
    assert_eq!(ep2.occurrences_selected, 1);
    assert!(dom.instances[&inst_a]
        .occurrences
        .values()
        .any(|o| o.node_id == "example:witness_reported"));
    assert!(dom.instances[&inst_b].occurrences.is_empty());

    // Instance-scoped ping about person:b satisfies B's case_alert only, NOT A's.
    world.advance_tick(1);
    world.emit_event_with(
        "example:case_ping",
        None,
        vec!["person:b".into()],
        Value::map([]),
    );
    let ep3 = dom.process_epoch(&world, 16).expect("epoch 3");
    assert_eq!(ep3.occurrences_selected, 1);
    assert!(dom.instances[&inst_b]
        .occurrences
        .values()
        .any(|o| o.node_id == "example:case_alert"));
    assert!(!dom.instances[&inst_a]
        .occurrences
        .values()
        .any(|o| o.node_id == "example:case_alert"));

    // Event about person:b satisfies B's witness_reported and does not re-fire A.
    world.advance_tick(1);
    world.emit_event_with(
        "example:report_found",
        Some("person:b"),
        vec![],
        Value::map([("severity", "high".into())]),
    );
    let ep4 = dom.process_epoch(&world, 16).expect("epoch 4");
    assert_eq!(ep4.occurrences_selected, 1);
    assert!(dom.instances[&inst_b]
        .occurrences
        .values()
        .any(|o| o.node_id == "example:witness_reported"));

    // The instance is itself a context: a ping about instance A, by its id, satisfies A's case_alert. B has had
    // its own already, and nothing else is selected.
    world.advance_tick(1);
    world.emit_event_with("example:case_ping", None, vec![inst_a.clone()], Value::map([]));
    let ep5 = dom.process_epoch(&world, 16).expect("epoch 5");
    assert_eq!(ep5.occurrences_selected, 1);
    let alerts = |inst: &str| dom.instances[inst].occurrences.values().filter(|o| o.node_id == "example:case_alert").count();
    assert_eq!((alerts(&inst_a), alerts(&inst_b)), (1, 1), "each instance was alerted once, by the ping about it");

    // What each instance keeps (spec 9.3: "store the event ID and consumption scope"). A ping is read against the
    // instance's own context, which does not change: each keeps the ping about it and not the other's. A report is
    // read against whoever holds the witness role, and this role may be given to someone else, so each keeps every
    // report (the next test pins a role and sees the difference). The type of every event reached both.
    let kept = |inst: &str| dom.instances[inst].matched_events.iter().map(|m| (m.event_type.as_str(), m.tick)).collect::<Vec<_>>();
    assert_eq!(kept(&inst_a), vec![("example:report_found", 1), ("example:report_found", 2), ("example:report_found", 4), ("example:case_ping", 5)]);
    assert_eq!(kept(&inst_b), vec![("example:report_found", 1), ("example:report_found", 2), ("example:case_ping", 3), ("example:report_found", 4)]);
    for inst in [&inst_a, &inst_b] {
        assert!(dom.instances[inst].seen_event_types.contains("example:report_found") && dom.instances[inst].seen_event_types.contains("example:case_ping"));
        assert!(dom.instances[inst].event_last_tick.is_empty(), "no condition of the graph names an event type without a context: no tick is kept");
    }
}

/// Spec 19.1 step 3: "Deduplicate by provider ID and event ID." A provider that publishes an event again, under
/// the id it had, leaves one record of it in the instance, before and after the domain is restored from a
/// checkpoint (the set of ids an instance has is derived from its records, spec 27.3 step 4).
#[test]
fn an_event_published_again_under_its_id_is_kept_once_also_after_a_restore() {
    let mut world = ReferenceNarrativeWorld::new("world:again");
    world.add_entity("person:a", "person", true);
    let mut pack = ContentPack::new("example:again_pack", "1");
    pack.add_graph(role_scoped_graph());
    let cfg = DomainConfig::new("dom:again", "world:again", 1);
    let mut dom = OmenDomain::create_domain(cfg.clone(), pack.clone(), &world.capabilities).unwrap();
    let inst = dom.instantiate_graph("example:witness_watch", BTreeMap::from([("witness".into(), Value::from("person:a"))]), "start").unwrap();

    world.advance_tick(1);
    world.emit_event_with("example:report_found", None, vec!["person:a".into()], Value::map([("severity", "low".into())]));
    let first_id = world.events[0].event_id.clone();
    dom.process_epoch(&world, 16).unwrap();
    let kept = |dom: &OmenDomain| dom.instances[&inst].matched_events.iter().map(|m| m.event_id.clone()).collect::<Vec<_>>();
    assert_eq!(kept(&dom), vec![first_id.clone()]);

    // The provider publishes it again: a new place in the stream, the same event.
    let publish_again = |world: &mut ReferenceNarrativeWorld| {
        world.advance_tick(1);
        world.emit_event_with("example:report_found", None, vec!["person:a".into()], Value::map([("severity", "low".into())]));
        world.events.last_mut().unwrap().event_id = first_id.clone();
    };
    publish_again(&mut world);
    assert_eq!(dom.process_epoch(&world, 16).unwrap().events_processed, 1);
    assert_eq!(kept(&dom), vec![first_id.clone()], "the same event is recorded once");

    let checkpoint = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    restored.restore_checkpoint(&checkpoint).unwrap();
    publish_again(&mut world);
    for d in [&mut dom, &mut restored] {
        assert_eq!(d.process_epoch(&world, 16).unwrap().events_processed, 1);
        assert_eq!(kept(d), vec![first_id.clone()], "and once after a restore");
    }
    assert_eq!(dom.state_hash(), restored.state_hash());
}

/// A role a host may give to another entity is about whoever holds it when the condition is read: an event about
/// the new holder that arrived before the role was theirs satisfies it, as it did when every event went to every
/// instance. So an instance keeps every event of the type for such a role. A role nothing can rebind keeps only
/// the events about its one entity.
#[test]
fn an_event_about_whoever_holds_a_role_now_satisfies_it_whenever_it_arrived() {
    let mut world = ReferenceNarrativeWorld::new("world:rebind");
    for p in ["person:a", "person:b", "person:c"] {
        world.add_entity(p, "person", true);
    }
    let graph = |id: &str, replacement_allowed: bool| {
        let mut g = GraphDef::new(id, 1);
        let mut witness = RoleDef::dynamic("example:witness", "person");
        witness.mode = RoleMode::Context("witness".into());
        witness.require_available = false;
        witness.replacement_allowed = replacement_allowed;
        g.add_role(witness);
        let mut heard = NodeDef::new("example:heard", "arc", NodeKind::Observe);
        heard.roles = vec!["example:witness".into()];
        heard.eligibility = CondExpr::EventMatched { event_type: "example:report_found".into(), scope: EventScope::Role, role_id: Some("example:witness".into()), payload_equals: BTreeMap::new(), consume: None };
        heard.repeat = RepeatPolicy { scope: RepeatScope::Binding { roles: vec!["example:witness".into()] }, max_count: 1, cooldown_ticks: 0, count_on_select: true };
        heard.outcomes.push(OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] });
        g.add_node(heard);
        g.completion_condition = CondExpr::Lit(TriBool::False);
        g
    };
    let mut pack = ContentPack::new("example:rebind_pack", "1");
    pack.add_graph(graph("example:open_role", true));
    pack.add_graph(graph("example:pinned_role", false));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:rebind", "world:rebind", 1), pack, &world.capabilities).unwrap();
    let context = || BTreeMap::from([("witness".to_string(), Value::from("person:a"))]);
    let open = dom.instantiate_graph("example:open_role", context(), "start:open").unwrap();
    let pinned = dom.instantiate_graph("example:pinned_role", context(), "start:pinned").unwrap();
    let heard_by = |dom: &OmenDomain, inst: &str| dom.instances[inst].occurrences.values().map(|o| o.bindings["example:witness"][0].clone()).collect::<Vec<_>>();
    let kept_about = |dom: &OmenDomain, inst: &str| dom.instances[inst].matched_events.iter().map(|m| m.subject_ids[0].clone()).collect::<Vec<_>>();

    // Reports about b and c while a holds the role: nobody hears.
    world.advance_tick(1);
    world.emit_event_with("example:report_found", None, vec!["person:b".into()], Value::map([]));
    world.emit_event_with("example:report_found", None, vec!["person:c".into()], Value::map([]));
    assert_eq!(dom.process_epoch(&world, 16).unwrap().occurrences_selected, 0, "no report is about person:a");
    assert_eq!(kept_about(&dom, &open), vec!["person:b", "person:c"], "the role may be anyone's later: every report is kept");
    assert!(kept_about(&dom, &pinned).is_empty(), "the role is person:a's and nobody else's: a report about another is not kept");

    // The host gives the open role to b: the report about b, which arrived a tick ago, is about its holder.
    world.advance_tick(1);
    let replace = |inst: &str| Value::map([("instance_id", inst.into()), ("role_id", "example:witness".into()), ("entity_id", "person:b".into()), ("cause", "host".into())]);
    dom.submit_input("host:give:open", "core:replace_binding", None, replace(&open)).unwrap();
    let refused = dom.submit_input("host:give:pinned", "core:replace_binding", None, replace(&pinned)).unwrap_err();
    assert_eq!(refused.code, nexus::ErrorCode::NotAuthorised, "the pinned role forbids replacement");
    assert_eq!(dom.process_epoch(&world, 16).unwrap().occurrences_selected, 1);
    assert_eq!(heard_by(&dom, &open), vec!["person:b"]);
    assert!(heard_by(&dom, &pinned).is_empty(), "the pinned role is still person:a's, and no report was about them");

    // A report about a: the pinned role hears it, and keeps it; the open role is b's now and has heard for b.
    world.advance_tick(1);
    world.emit_event_with("example:report_found", None, vec!["person:a".into()], Value::map([]));
    assert_eq!(dom.process_epoch(&world, 16).unwrap().occurrences_selected, 1);
    assert_eq!(heard_by(&dom, &pinned), vec!["person:a"]);
    assert_eq!(kept_about(&dom, &pinned), vec!["person:a"]);
    assert_eq!(heard_by(&dom, &open), vec!["person:b"], "nothing new for the open role: its holder is b, once per holder");
}

/// What a committed event leaves in an instance (spec 9.3): its type always; its tick for a type a condition names
/// without a context; nothing more for a type no condition of the graph names.
#[test]
fn an_instance_takes_the_type_of_every_event_and_the_tick_of_those_its_conditions_name() {
    let mut world = ReferenceNarrativeWorld::new("world:types");
    let mut g = GraphDef::new("example:bell", 1);
    let mut rang = NodeDef::new("example:rang", "arc", NodeKind::Observe);
    rang.eligibility = CondExpr::EventOccurred { event_type: "example:alarm".into() };
    rang.outcomes.push(OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] });
    g.add_node(rang);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    let mut pack = ContentPack::new("example:types_pack", "1");
    pack.add_graph(g);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:types", "world:types", 1), pack, &world.capabilities).unwrap();
    let first = dom.instantiate_graph("example:bell", BTreeMap::new(), "start:1").unwrap();

    world.advance_tick(3);
    world.emit_event("example:unrelated", Value::map([]));
    world.emit_event("example:alarm", Value::map([]));
    assert_eq!(dom.process_epoch(&world, 16).unwrap().occurrences_selected, 1);
    // An instance started after those events has seen neither (spec 9.3: "Evaluate a new instance against its
    // initial frontier"); it sees what comes after.
    let second = dom.instantiate_graph("example:bell", BTreeMap::new(), "start:2").unwrap();
    world.advance_tick(2);
    world.emit_event("example:unrelated", Value::map([]));
    assert_eq!(dom.process_epoch(&world, 16).unwrap().occurrences_selected, 0, "the second instance has seen no alarm");

    let (a, b) = (&dom.instances[&first], &dom.instances[&second]);
    assert_eq!(a.seen_event_types.iter().map(String::as_str).collect::<Vec<_>>(), vec!["example:alarm", "example:unrelated"]);
    assert_eq!(b.seen_event_types.iter().map(String::as_str).collect::<Vec<_>>(), vec!["example:unrelated"]);
    assert_eq!(a.event_last_tick, BTreeMap::from([("example:alarm".to_string(), 3)]), "the tick of the type the condition names, and of no other");
    assert!(b.event_last_tick.is_empty() && a.matched_events.is_empty() && b.matched_events.is_empty(), "no condition keeps a record of an event");

    world.advance_tick(1);
    world.emit_event("example:alarm", Value::map([]));
    assert_eq!(dom.process_epoch(&world, 16).unwrap().occurrences_selected, 1, "the second instance hears the next alarm");
    assert_eq!(dom.instances[&first].event_last_tick["example:alarm"], 6);
    assert_eq!(dom.instances[&second].event_last_tick["example:alarm"], 6);
}

#[test]
fn globally_scoped_conditions_still_receive_global_events_and_survive_restore() {
    let mut world = ReferenceNarrativeWorld::new("world:evglobal");
    world.add_entity("person:x", "person", true);

    let mut g = GraphDef::new("example:global_watch", 1);
    g.arcs.push("example:main".into());

    let mut global_node = NodeDef::new("example:bell_rang", "example:main", NodeKind::Observe);
    global_node.eligibility = CondExpr::EventMatched {
        event_type: "example:alarm".into(),
        scope: EventScope::Global,
        role_id: None,
        payload_equals: BTreeMap::new(),
        consume: None,
    };
    global_node.outcomes.push(OutcomeDef {
        id: "heard".into(),
        when: CondExpr::Lit(TriBool::True),
        order: Some(1),
        effects: vec![NarrativeEffect::EstablishAssertion {
            proposition: "example:alarm_heard".into(),
            perspective: "narrator".into(),
        }],
    });
    g.add_node(global_node);
    g.completion_condition = CondExpr::Lit(TriBool::False);

    let mut pack = ContentPack::new("example:global_pack", "1.0.0");
    pack.add_graph(g);

    let mut dom = OmenDomain::create_domain(
        DomainConfig::new("dom:global", "world:evglobal", 1),
        pack.clone(),
        &world.capabilities,
    )
    .expect("domain creates");

    let iid = dom
        .instantiate_graph("example:global_watch", BTreeMap::new(), "cmd:g1")
        .expect("inst");
    let other = dom
        .instantiate_graph("example:global_watch", BTreeMap::from([("subject".to_string(), Value::from("person:elsewhere"))]), "cmd:g2")
        .expect("another instance, about someone the event does not name");

    world.advance_tick(1);
    world.emit_event_with(
        "example:alarm",
        Some("person:x"),
        vec!["loc:tower".into()],
        Value::map([("level", 3i64.into())]),
    );
    let ep1 = dom.process_epoch(&world, 16).expect("epoch 1");
    assert_eq!(ep1.occurrences_selected, 2, "a global condition receives the event in every instance, whatever the instance is about");
    assert_eq!(dom.instances[&other].matched_events.len(), 1);
    assert_eq!(dom.instances[&other].occurrences.len(), 1);
    assert_eq!(dom.instances[&iid].matched_events.len(), 1);
    assert_eq!(dom.instances[&iid].matched_events[0].event_type, "example:alarm");
    assert_eq!(dom.instances[&iid].matched_events[0].actor_id.as_deref(), Some("person:x"));

    // Checkpoint and restore preserves matched_events and state hash.
    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(
        DomainConfig::new("dom:global", "world:evglobal", 1),
        pack,
        &world.capabilities,
    )
    .expect("restored domain creates");
    restored.restore_checkpoint(&cp).expect("restore");
    assert_eq!(restored.state_hash(), dom.state_hash());
    assert_eq!(restored.instances[&iid].matched_events.len(), 1);
    assert_eq!(
        restored.instances[&iid].matched_events[0].event_id,
        dom.instances[&iid].matched_events[0].event_id
    );
}

/// OM-03.T1, through the loader: the condition is data, under one name (`event_matched`) with one name for each
/// of its parts (rule 2). An instance-scoped and a role-scoped condition loaded from data match only in their
/// context; the payload must be the one asked for.
#[test]
fn a_contextual_event_condition_is_loaded_from_data_under_one_name() {
    let graph = |eligibility: &str| {
        let json = format!(
            r#"{{
              "roles": [{{"id": "example:witness", "entity_type": "person", "mode": "context", "context_key": "witness"}}],
              "nodes": [{{"id": "example:hears", "kind": "observe", "roles": ["example:witness"], "eligibility": {eligibility}, "outcomes": [{{"id": "ok", "order": 1}}]}}],
              "completion_condition": {{"op": "lit", "value": "false"}}
            }}"#
        );
        omen::load::parse_graph_def("example:watch", &nexus::json::parse(&json).unwrap())
    };
    let by_role = r#"{"op": "event_matched", "event_type": "example:report_found", "scope": "role", "role": "example:witness", "payload_equals": {"severity": "high"}}"#;
    let by_instance = r#"{"op": "event_matched", "event_type": "example:report_found", "scope": "instance"}"#;
    let anywhere = r#"{"op": "event_matched", "event_type": "example:report_found", "payload_equals": {"severity": "high"}}"#;
    let node = |g: &GraphDef| g.nodes["example:hears"].eligibility.clone();
    let high = BTreeMap::from([("severity".to_string(), Value::from("high"))]);
    let matched = |scope, role_id: Option<&str>, payload_equals: &BTreeMap<String, Value>| CondExpr::EventMatched {
        event_type: "example:report_found".into(),
        scope,
        role_id: role_id.map(str::to_string),
        payload_equals: payload_equals.clone(),
        consume: None,
    };
    assert_eq!(node(&graph(by_role).unwrap()), matched(EventScope::Role, Some("example:witness"), &high));
    assert_eq!(node(&graph(by_instance).unwrap()), matched(EventScope::Instance, None, &BTreeMap::new()));
    assert_eq!(node(&graph(anywhere).unwrap()), matched(EventScope::Global, None, &high), "no scope: any matching event");

    // One name for the condition and for each part: the other spellings are not content.
    for refused in [
        r#"{"op": "event_about_role", "event_type": "example:report_found", "role": "example:witness"}"#,
        r#"{"op": "event_occurred", "event_type": "example:report_found", "scope": "instance"}"#,
        r#"{"op": "event_occurred", "event_type": "example:report_found", "payload_equals": {"severity": "high"}}"#,
        r#"{"op": "event_matched", "event_type": "example:report_found", "scope": "role", "role_id": "example:witness"}"#,
        r#"{"op": "event_matched", "event_type": "example:report_found", "scope": "role"}"#,
        r#"{"op": "event_matched", "event_type": "example:report_found", "scope": "instance", "role": "example:witness"}"#,
        r#"{"op": "event_matched", "event_type": "example:report_found", "scope": "nearby"}"#,
        r#"{"op": "event_matched", "event_type": "example:report_found", "payload_equals": "high"}"#,
    ] {
        let e = graph(refused).err().unwrap_or_else(|| panic!("{refused} was accepted"));
        assert_eq!(e.code, nexus::ErrorCode::InvalidSchema, "{refused}: {}", e.message);
    }

    // The loaded conditions at run time: two instances of each graph, about a and about b.
    let run = |eligibility: &str, event: (Option<&str>, &str)| {
        let mut world = ReferenceNarrativeWorld::new("world:data");
        world.add_entity("person:a", "person", true);
        world.add_entity("person:b", "person", true);
        let mut pack = ContentPack::new("example:data", "1");
        pack.add_graph(graph(eligibility).unwrap());
        let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:data", "world:data", 1), pack, &world.capabilities).unwrap();
        let a = dom.instantiate_graph("example:watch", BTreeMap::from([("witness".into(), Value::from("person:a"))]), "a").unwrap();
        let b = dom.instantiate_graph("example:watch", BTreeMap::from([("witness".into(), Value::from("person:b"))]), "b").unwrap();
        world.advance_tick(1);
        world.emit_event_with("example:report_found", event.0, vec![], Value::map([("severity", event.1.into())]));
        dom.process_epoch(&world, 16).unwrap();
        (dom.instances[&a].occurrences.len(), dom.instances[&b].occurrences.len())
    };
    assert_eq!(run(by_role, (Some("person:a"), "high")), (1, 0), "about a's witness");
    assert_eq!(run(by_role, (Some("person:b"), "high")), (0, 1), "about b's witness");
    assert_eq!(run(by_role, (Some("person:a"), "low")), (0, 0), "the payload is not the one asked for");
    assert_eq!(run(by_instance, (Some("person:b"), "low")), (0, 1), "about b's instance, whatever the payload");
    assert_eq!(run(by_instance, (None, "high")), (0, 0), "about nobody");
    assert_eq!(run(anywhere, (None, "high")), (1, 1), "a global condition: every instance");
    assert_eq!(run(anywhere, (None, "low")), (0, 0));
}
