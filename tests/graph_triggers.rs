//! OM-01.T1–T3: Declared graph-level activation triggers, contextual role binding,
//! eligibility/deduplication, repeat policy, cooldown, role constraints, budget, explainability,
//! and checkpoint persistence.

use nexus::Value;
use omen::{
    CondExpr, ContentPack, DomainConfig, GraphDef, GraphTrigger, NarrativeEffect, NodeDef,
    NodeKind, OmenDomain, OutcomeDef, ReferenceNarrativeWorld, RoleDef, RoleMode, TriBool,
};
use std::collections::BTreeMap;

fn inquiry_template_with_trigger(trigger: GraphTrigger) -> GraphDef {
    let mut g = GraphDef::new("example:triggered_inquiry", 1);
    g.arcs.push("example:main".into());
    g.activation_triggers.push(trigger);

    let mut suspect = RoleDef::dynamic("example:suspect", "person");
    suspect.mode = RoleMode::Context("suspect".into());
    suspect.require_available = true;
    g.add_role(suspect);

    let mut place = RoleDef::dynamic("example:place", "location");
    place.mode = RoleMode::Context("place".into());
    place.require_available = true;
    g.add_role(place);

    let mut open = NodeDef::new("example:open_case", "example:main", NodeKind::Narrative);
    open.roles = vec!["example:suspect".into(), "example:place".into()];
    open.eligibility = CondExpr::Lit(TriBool::True);
    open.outcomes.push(OutcomeDef {
        id: "opened".into(),
        when: CondExpr::Lit(TriBool::True),
        order: Some(1),
        effects: vec![NarrativeEffect::EstablishAssertion {
            proposition: "example:case_opened".into(),
            perspective: "narrator".into(),
        }],
    });
    g.add_node(open);
    g.completion_condition = CondExpr::HasAssertion {
        proposition: "example:case_opened".into(),
    };
    g
}

#[test]
fn a_permitted_state_change_activates_a_template_and_binds_contextual_roles() {
    let mut world = ReferenceNarrativeWorld::new("world:triggers");
    world.add_entity("person:alice", "person", true);
    world.add_entity("loc:market", "location", true);
    world.set_fact("example:peace_broken", Value::Bool(true));

    let mut context_map = BTreeMap::new();
    context_map.insert("suspect".into(), "$subject".into());
    context_map.insert("place".into(), "location".into());

    let trigger = GraphTrigger {
        id: "trigger:theft".into(),
        event_type: Some("example:theft_committed".into()),
        condition: Some(CondExpr::WorldFactEquals {
            key: "example:peace_broken".into(),
            value: Value::Bool(true),
        }),
        context_map,
        max_instances: Some(5),
        cooldown_ticks: 0,
        dedup_key: vec!["suspect".into()],
        priority: 10,
    };

    let mut pack = ContentPack::new("example:trigger_pack", "1.0.0");
    pack.add_graph(inquiry_template_with_trigger(trigger));

    let mut dom = OmenDomain::create_domain(
        DomainConfig::new("dom:triggers", "world:triggers", 1),
        pack,
        &world.capabilities,
    )
    .expect("domain creates");

    // Before the state change event, no instance exists.
    let ep0 = dom.process_epoch(&world, 16).expect("epoch 0");
    assert_eq!(dom.instances.len(), 0);
    assert_eq!(ep0.occurrences_selected, 0);

    // Emit the committed state change with subject and payload.
    world.advance_tick(1);
    world.emit_event_with(
        "example:theft_committed",
        Some("person:guard"),
        vec!["person:alice".into()],
        Value::map([("location", "loc:market".into())]),
    );

    let ep1 = dom.process_epoch(&world, 16).expect("epoch 1");
    assert_eq!(dom.instances.len(), 1, "trigger should instantiate exactly one graph");
    assert_eq!(ep1.occurrences_selected, 1, "node inside instantiated graph should be selected");

    let inst = dom.instances.values().next().unwrap();
    assert_eq!(inst.graph_id, "example:triggered_inquiry");
    assert_eq!(inst.context.get("suspect").and_then(Value::as_str), Some("person:alice"));
    assert_eq!(inst.context.get("place").and_then(Value::as_str), Some("loc:market"));
    assert_eq!(inst.bindings["example:suspect"].entities, vec!["person:alice"]);
    assert_eq!(inst.bindings["example:place"].entities, vec!["loc:market"]);

    let trace = dom.explain_activation("example:triggered_inquiry");
    assert!(trace.iter().any(|d| d.activated && d.instance_id.as_deref() == Some(&inst.instance_id)));
}

#[test]
fn ineligible_template_and_duplicate_events_do_not_create_duplicate_instances() {
    let mut world = ReferenceNarrativeWorld::new("world:triggers2");
    world.add_entity("person:bob", "person", true);
    world.add_entity("loc:dock", "location", true);
    // Eligibility condition is FALSE initially.
    world.set_fact("example:peace_broken", Value::Bool(false));

    let mut context_map = BTreeMap::new();
    context_map.insert("suspect".into(), "$subject".into());
    context_map.insert("place".into(), "location".into());

    let trigger = GraphTrigger {
        id: "trigger:theft".into(),
        event_type: Some("example:theft_committed".into()),
        condition: Some(CondExpr::WorldFactEquals {
            key: "example:peace_broken".into(),
            value: Value::Bool(true),
        }),
        context_map,
        max_instances: Some(1),
        cooldown_ticks: 0,
        dedup_key: vec!["suspect".into()],
        priority: 10,
    };

    let mut pack = ContentPack::new("example:trigger_pack", "1.0.0");
    pack.add_graph(inquiry_template_with_trigger(trigger));
    let mut dom = OmenDomain::create_domain(
        DomainConfig::new("dom:triggers2", "world:triggers2", 2),
        pack,
        &world.capabilities,
    )
    .expect("domain creates");

    // Ineligible template does not activate.
    world.advance_tick(1);
    world.emit_event_with(
        "example:theft_committed",
        None,
        vec!["person:bob".into()],
        Value::map([("location", "loc:dock".into())]),
    );
    dom.process_epoch(&world, 16).expect("epoch 1");
    assert_eq!(dom.instances.len(), 0, "ineligible template must not activate");
    assert!(dom
        .explain_activation("example:triggered_inquiry")
        .iter()
        .any(|d| !d.activated && d.reason.contains("ELIGIBILITY")));

    // Now make it eligible and emit two events for the same dedup_key (suspect = person:bob).
    world.set_fact("example:peace_broken", Value::Bool(true));
    world.advance_tick(1);
    world.emit_event_with(
        "example:theft_committed",
        None,
        vec!["person:bob".into()],
        Value::map([("location", "loc:dock".into())]),
    );
    world.emit_event_with(
        "example:theft_committed",
        None,
        vec!["person:bob".into()],
        Value::map([("location", "loc:dock".into())]),
    );
    dom.process_epoch(&world, 16).expect("epoch 2");
    assert_eq!(dom.instances.len(), 1, "duplicate event / dedup_key must not create duplicate instance");

    // Re-running epoch at same cursor creates nothing.
    dom.process_epoch(&world, 16).expect("epoch 3");
    assert_eq!(dom.instances.len(), 1);
}

#[test]
fn activation_respects_repeat_cooldown_role_constraints_budget_and_is_explainable() {
    let mut world = ReferenceNarrativeWorld::new("world:triggers3");
    world.add_entity("person:c1", "person", true);
    world.add_entity("person:c2", "person", false); // unavailable -> fails role constraint
    world.add_entity("person:c3", "person", true);
    world.add_entity("loc:square", "location", true);

    let mut cm = BTreeMap::new();
    cm.insert("suspect".into(), "$subject".into());
    cm.insert("place".into(), "location".into());

    let trig_high = GraphTrigger {
        id: "trigger:high".into(),
        event_type: Some("example:incident".into()),
        condition: None,
        context_map: cm.clone(),
        max_instances: Some(2),
        cooldown_ticks: 5,
        dedup_key: vec!["suspect".into()],
        priority: 50,
    };
    let trig_low = GraphTrigger {
        id: "trigger:low".into(),
        event_type: Some("example:incident".into()),
        condition: None,
        context_map: cm,
        max_instances: Some(2),
        cooldown_ticks: 5,
        dedup_key: vec!["suspect".into()],
        priority: 10,
    };

    let mut g_high = inquiry_template_with_trigger(trig_high);
    g_high.id = "example:high_graph".into();
    let mut g_low = inquiry_template_with_trigger(trig_low);
    g_low.id = "example:low_graph".into();

    let mut pack = ContentPack::new("example:trigger_pack", "1.0.0");
    pack.add_graph(g_high);
    pack.add_graph(g_low);

    let mut dom = OmenDomain::create_domain(
        DomainConfig::new("dom:triggers3", "world:triggers3", 3),
        pack.clone(),
        &world.capabilities,
    )
    .expect("domain creates");

    // 1. Role constraint: person:c2 is unavailable -> neither graph activates, trace explains ROLE_CONSTRAINT.
    world.advance_tick(1);
    world.emit_event_with(
        "example:incident",
        None,
        vec!["person:c2".into()],
        Value::map([("location", "loc:square".into())]),
    );
    dom.process_epoch(&world, 10).expect("epoch 1");
    assert_eq!(dom.instances.len(), 0);
    assert!(dom
        .explain_activation("example:high_graph")
        .iter()
        .any(|d| !d.activated && d.reason.contains("ROLE_CONSTRAINT")));

    // 2. Budget: person:c1 is available, both graphs match, but work_budget = 1 -> only higher priority activates.
    world.advance_tick(1); // tick 2
    world.emit_event_with(
        "example:incident",
        None,
        vec!["person:c1".into()],
        Value::map([("location", "loc:square".into())]),
    );
    dom.process_epoch(&world, 1).expect("epoch 2");
    assert_eq!(dom.instances.len(), 1);
    assert_eq!(dom.instances.values().next().unwrap().graph_id, "example:high_graph");
    assert!(dom
        .explain_activation("example:low_graph")
        .iter()
        .any(|d| !d.activated && d.reason == "BUDGET_EXHAUSTED"));

    // 3. Cooldown: at tick 4 (< 2 + 5), another incident for person:c1 is blocked by cooldown for high_graph.
    world.advance_tick(2); // tick 4
    world.emit_event_with(
        "example:incident",
        None,
        vec!["person:c1".into()],
        Value::map([("location", "loc:square".into())]),
    );
    dom.process_epoch(&world, 10).expect("epoch 3");
    assert!(dom
        .explain_activation("example:high_graph")
        .iter()
        .any(|d| !d.activated && d.reason == "TRIGGER_COOLDOWN"));

    // 4. Checkpoint & restore preserves trigger cooldowns and counts.
    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(
        DomainConfig::new("dom:triggers3", "world:triggers3", 3),
        pack,
        &world.capabilities,
    )
    .expect("restored domain creates");
    restored.restore_checkpoint(&cp).expect("restore");
    assert_eq!(restored.state_hash(), dom.state_hash());

    // At tick 5 (still within cooldown 2 + 5 = 7), restored domain still blocks high_graph for person:c1.
    world.advance_tick(1); // tick 5
    world.emit_event_with(
        "example:incident",
        None,
        vec!["person:c1".into()],
        Value::map([("location", "loc:square".into())]),
    );
    restored.process_epoch(&world, 10).expect("epoch 4");
    assert_eq!(
        restored
            .instances
            .values()
            .filter(|i| i.graph_id == "example:high_graph")
            .count(),
        1,
        "restored cooldown must still block high_graph"
    );

    // At tick 7 (2 + 5), cooldown has elapsed -> high_graph activates a 2nd time for person:c1.
    world.advance_tick(2); // tick 7
    world.emit_event_with(
        "example:incident",
        None,
        vec!["person:c1".into()],
        Value::map([("location", "loc:square".into())]),
    );
    restored.process_epoch(&world, 10).expect("epoch 5");
    assert_eq!(
        restored
            .instances
            .values()
            .filter(|i| i.graph_id == "example:high_graph")
            .count(),
        2
    );

    // At tick 13 (after cooldown), max_instances = 2 is now exhausted -> blocked with TRIGGER_REPEAT_EXHAUSTED.
    world.advance_tick(6); // tick 13
    world.emit_event_with(
        "example:incident",
        None,
        vec!["person:c1".into()],
        Value::map([("location", "loc:square".into())]),
    );
    restored.process_epoch(&world, 10).expect("epoch 6");
    assert_eq!(
        restored
            .instances
            .values()
            .filter(|i| i.graph_id == "example:high_graph")
            .count(),
        2
    );
    assert!(restored
        .explain_activation("example:high_graph")
        .iter()
        .any(|d| !d.activated && d.reason == "TRIGGER_REPEAT_EXHAUSTED"));
}
