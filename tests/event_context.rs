//! OM-03.T1–T2: Contextual (instance-scoped and role-scoped) event conditions,
//! global event conditions, matched-event record persistence across checkpoint/restore.

use nexus::Value;
use omen::{
    CondExpr, ContentPack, DomainConfig, EventScope, GraphDef, NarrativeEffect, NodeDef, NodeKind,
    OmenDomain, OutcomeDef, ReferenceNarrativeWorld, RoleDef, RoleMode, TriBool,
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

    world.advance_tick(1);
    world.emit_event_with(
        "example:alarm",
        Some("person:x"),
        vec!["loc:tower".into()],
        Value::map([("level", 3i64.into())]),
    );
    let ep1 = dom.process_epoch(&world, 16).expect("epoch 1");
    assert_eq!(ep1.occurrences_selected, 1);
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
