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

// ------------------------------------------------------------------------------------------------------------------
// The same criteria, case by case: content loaded from data, a true duplicate, a trigger on a world condition, an
// activation the budget refuses, and each role constraint.

/// A pack as an authoring tool writes it. One template, started by a reported theft when the peace is broken.
const THEFT_PACK: &str = r#"{
  "pack_id": "example:from_data", "version": "1", "schema_version": 2,
  "graphs": {
    "example:theft_inquiry": {
      "roles": [
        {"id": "example:suspect", "entity_type": "person", "mode": "context", "context_key": "suspect"},
        {"id": "example:accuser", "entity_type": "person", "mode": "context", "context_key": "accuser"}
      ],
      "nodes": [
        {"id": "example:open_case", "kind": "narrative", "roles": ["example:suspect", "example:accuser"],
         "outcomes": [{"id": "opened", "order": 1}]}
      ],
      "completion_condition": {"op": "lit", "value": "false"},
      "activation_triggers": [
        {"id": "example:on_theft", "event_type": "example:theft_committed",
         "condition": {"op": "fact_equals", "key": "example:peace_broken", "value": true},
         "context_map": {"suspect": "$subject", "accuser": "$actor", "place": "location", "report": "$event_id"},
         "dedup_key": ["suspect"], "max_instances": 5, "priority": 3}
      ]
    }
  }
}"#;

fn theft_domain(world: &ReferenceNarrativeWorld) -> OmenDomain {
    let pack = omen::load::content_pack(&nexus::json::parse(THEFT_PACK).unwrap()).unwrap();
    OmenDomain::create_domain(DomainConfig::new("dom:data", "world:data", 1), pack, &world.capabilities).unwrap()
}

fn theft_world() -> ReferenceNarrativeWorld {
    let mut world = ReferenceNarrativeWorld::new("world:data");
    for person in ["person:alice", "person:guard"] {
        world.add_entity(person, "person", true);
    }
    world.set_fact("example:peace_broken", Value::Bool(true));
    world
}

/// OM-01.T1, through the loader: the trigger, its condition and its context map are data. The context comes from
/// the event's subject, its actor, a payload field and its id; the roles are bound from the context; the trace
/// says what was decided, for which event, with which context.
#[test]
fn a_template_loaded_from_data_is_started_by_the_event_it_declares_with_its_context_from_the_event() {
    let mut world = theft_world();
    let mut dom = theft_domain(&world);
    world.advance_tick(1);
    world.emit_event_with("example:unrelated", Some("person:guard"), vec!["person:alice".into()], Value::map([]));
    world.emit_event_with("example:theft_committed", Some("person:guard"), vec!["person:alice".into()], Value::map([("location", "loc:market".into())]));
    let theft = world.events.last().unwrap().event_id.clone();
    let r = dom.process_epoch(&world, 16).unwrap();
    assert_eq!((dom.instances.len(), r.occurrences_selected), (1, 1));
    let inst = dom.instances.values().next().unwrap();
    let expected_context = BTreeMap::from([
        ("accuser".to_string(), Value::from("person:guard")),
        ("place".to_string(), Value::from("loc:market")),
        ("report".to_string(), Value::from(theft.as_str())),
        ("suspect".to_string(), Value::from("person:alice")),
    ]);
    assert_eq!((inst.graph_id.as_str(), &inst.context), ("example:theft_inquiry", &expected_context));
    assert_eq!((inst.bindings["example:suspect"].entities.clone(), inst.bindings["example:accuser"].entities.clone()), (vec!["person:alice".to_string()], vec!["person:guard".to_string()]));

    let trace = dom.activation_trace();
    assert_eq!(trace.len(), 1, "one decision: the unrelated event is no trigger's");
    let d = &trace[0];
    assert_eq!((d.tick, d.graph_id.as_str(), d.trigger_id.as_str(), d.event_id.as_deref()), (1, "example:theft_inquiry", "example:on_theft", Some(theft.as_str())));
    assert_eq!((d.activated, d.reason.as_str(), d.instance_id.as_deref()), (true, "ACTIVATED", Some(inst.instance_id.as_str())));
    assert_eq!((d.dedup_key.as_str(), &d.context), ("example:theft_inquiry|example:on_theft|suspect=person:alice", &expected_context));
    assert!(dom.journal.iter().any(|e| e.event_type == "graph.instantiated" && e.instance_id == inst.instance_id));
}

/// OM-01.T2: "A duplicate event does not create a duplicate instance." The provider publishes the theft again,
/// under the id it had: nothing starts, though the trigger's repeat policy would allow four more, and the trace
/// says why. A different theft by the same suspect is another event, and starts another.
#[test]
fn an_event_published_again_under_its_id_starts_nothing() {
    let mut world = theft_world();
    let mut dom = theft_domain(&world);
    let report_theft = |world: &mut ReferenceNarrativeWorld| {
        world.advance_tick(1);
        world.emit_event_with("example:theft_committed", Some("person:guard"), vec!["person:alice".into()], Value::map([("location", "loc:market".into())]));
        world.events.last().unwrap().event_id.clone()
    };
    let first = report_theft(&mut world);
    dom.process_epoch(&world, 16).unwrap();
    assert_eq!(dom.instances.len(), 1);

    // Again, in a later batch, and twice in one batch; before and after a restore.
    for restore in [false, true] {
        if restore {
            let checkpoint = dom.export_checkpoint();
            dom = theft_domain(&world);
            dom.restore_checkpoint(&checkpoint).unwrap();
        }
        for _ in 0..2 {
            report_theft(&mut world);
            world.events.last_mut().unwrap().event_id = first.clone();
        }
        let r = dom.process_epoch(&world, 16).unwrap();
        assert_eq!((r.events_processed, dom.instances.len()), (2, 1), "restored: {restore}");
        let decisions: Vec<(Option<&str>, bool, &str)> = dom.activation_trace().iter().rev().take(2).map(|d| (d.event_id.as_deref(), d.activated, d.reason.as_str())).collect();
        assert_eq!(decisions, vec![(Some(first.as_str()), false, "DUPLICATE_EVENT"); 2], "restored: {restore}");
    }

    let second = report_theft(&mut world);
    assert_ne!(second, first);
    dom.process_epoch(&world, 16).unwrap();
    assert_eq!(dom.instances.len(), 2, "another theft is another event");
}

/// A trigger on a world condition alone (no event type). The state change is the condition becoming true: the
/// template starts then, once, and not again in every epoch the condition stays true. When the condition has been
/// false and is true again, that is another change. The trace records a decision when there is one to make.
#[test]
fn a_world_condition_starts_a_template_when_it_becomes_true_and_not_again_while_it_stays_true() {
    let pack = || {
        let json = r#"{
          "pack_id": "example:conditions", "version": "1", "schema_version": 2,
          "graphs": {"example:famine_relief": {
            "nodes": [{"id": "example:appeal", "kind": "narrative", "outcomes": [{"id": "ok", "order": 1}]}],
            "completion_condition": {"op": "lit", "value": "false"},
            "activation_triggers": [{"id": "example:on_famine", "condition": {"op": "fact_equals", "key": "example:famine", "value": true}}]
          }}
        }"#;
        omen::load::content_pack(&nexus::json::parse(json).unwrap()).unwrap()
    };
    let mut world = ReferenceNarrativeWorld::new("world:conditions");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:conditions", "world:conditions", 1), pack(), &world.capabilities).unwrap();
    let epoch = |world: &mut ReferenceNarrativeWorld, dom: &mut OmenDomain| {
        world.advance_tick(1);
        dom.process_epoch(world, 16).unwrap();
        (dom.instances.len(), dom.activation_trace().len())
    };
    assert_eq!(epoch(&mut world, &mut dom), (0, 1), "tick 1: no famine; the decision not to start is recorded");
    assert_eq!(dom.activation_trace()[0].reason, "ELIGIBILITY_UNKNOWN", "the world has not said");
    assert_eq!(epoch(&mut world, &mut dom), (0, 1), "tick 2: nothing changed, nothing more is recorded");
    world.set_fact("example:famine", Value::Bool(true));
    assert_eq!(epoch(&mut world, &mut dom), (1, 2), "tick 3: the famine begins and relief starts");
    let started = dom.activation_trace()[1].clone();
    assert_eq!((started.activated, started.reason.as_str(), started.event_id.clone(), started.tick), (true, "ACTIVATED", None, 3));
    for tick in 4..=6 {
        assert_eq!(epoch(&mut world, &mut dom), (1, 2), "tick {tick}: the famine goes on; it is the same famine");
    }
    // The fact that the condition has been acted on is state: a restored domain does not start relief again.
    let checkpoint = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("dom:conditions", "world:conditions", 1), pack(), &world.capabilities).unwrap();
    restored.restore_checkpoint(&checkpoint).unwrap();
    assert_eq!(restored.state_hash(), dom.state_hash());
    world.advance_tick(1);
    restored.process_epoch(&world, 16).unwrap();
    dom.process_epoch(&world, 16).unwrap();
    assert_eq!((restored.instances.len(), dom.instances.len()), (1, 1), "tick 7");
    assert_eq!(restored.state_hash(), dom.state_hash());

    world.set_fact("example:famine", Value::Bool(false));
    assert_eq!(epoch(&mut world, &mut dom), (1, 3), "tick 8: the famine ends");
    assert_eq!(dom.activation_trace()[2].reason, "ELIGIBILITY_FALSE");
    world.set_fact("example:famine", Value::Bool(true));
    assert_eq!(epoch(&mut world, &mut dom), (2, 4), "tick 9: another famine, another relief");
    assert_eq!(epoch(&mut world, &mut dom), (2, 4), "tick 10");
}

/// OM-01.T3, the budget: an activation the epoch's budget refuses is not lost with the event that asked for it
/// (spec 19.2: "When a limit is reached, return `WORK_LIMIT_REACHED` and preserve pending work"). It is made in a
/// later epoch, in the order it would have had, also by a domain restored in between.
#[test]
fn an_activation_the_budget_refused_is_made_in_a_later_epoch() {
    let mut world = theft_world();
    for person in ["person:b", "person:c", "person:d"] {
        world.add_entity(person, "person", true);
    }
    let mut dom = theft_domain(&world);
    world.advance_tick(1);
    for suspect in ["person:b", "person:c", "person:d"] {
        world.emit_event_with("example:theft_committed", Some("person:guard"), vec![suspect.into()], Value::map([("location", "loc:market".into())]));
    }
    let suspects = |dom: &OmenDomain| dom.instances.values().map(|i| i.context["suspect"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let r = dom.process_epoch(&world, 1).unwrap();
    assert_eq!(suspects(&dom), vec!["person:b"], "a budget of one: the first theft, in event order");
    assert!(r.work_limit_reached, "two activations are pending");
    let refused: Vec<&str> = dom.activation_trace().iter().filter(|d| d.reason == "BUDGET_EXHAUSTED").map(|d| d.context["suspect"].as_str().unwrap()).collect();
    assert_eq!(refused, vec!["person:c", "person:d"]);

    // The pending activations are state.
    let checkpoint = dom.export_checkpoint();
    let mut restored = theft_domain(&world);
    restored.restore_checkpoint(&checkpoint).unwrap();
    assert_eq!(restored.state_hash(), dom.state_hash());

    world.advance_tick(1);
    for d in [&mut dom, &mut restored] {
        let r = d.process_epoch(&world, 1).unwrap();
        assert_eq!((r.events_processed, suspects(d)), (0, vec!["person:b".to_string(), "person:c".to_string()]), "no new event: the pending activation is made");
        assert!(r.work_limit_reached, "one is still pending");
    }
    world.advance_tick(1);
    let r = dom.process_epoch(&world, 16).unwrap();
    assert_eq!(suspects(&dom), vec!["person:b", "person:c", "person:d"]);
    assert!(!r.work_limit_reached);
    world.advance_tick(1);
    dom.process_epoch(&world, 16).unwrap();
    assert_eq!(dom.instances.len(), 3, "each was made once");
    assert_eq!(dom.activation_trace().iter().filter(|d| d.activated).count(), 3);
}

/// OM-01.T3, the role constraints: each one refuses the activation and the trace says which.
#[test]
fn each_role_constraint_refuses_an_activation_and_the_trace_says_which() {
    let mut context_map = BTreeMap::new();
    context_map.insert("suspect".to_string(), "$subject".to_string());
    context_map.insert("place".to_string(), "location".to_string());
    context_map.insert("accuser".to_string(), "$actor".to_string());
    let trigger = GraphTrigger { id: "trigger:theft".into(), event_type: Some("example:theft_committed".into()), condition: None, context_map, max_instances: None, cooldown_ticks: 0, dedup_key: vec!["suspect".into()], priority: 0 };
    let mut g = inquiry_template_with_trigger(trigger);
    // The accuser must know of the theft and must not be the suspect.
    let mut accuser = RoleDef::dynamic("example:accuser", "person");
    accuser.mode = RoleMode::Context("accuser".into());
    accuser.required_fact = Some("example:saw_the_theft".into());
    accuser.distinct_from = vec!["example:suspect".into()];
    g.add_role(accuser);
    let mut pack = ContentPack::new("example:constraints", "1");
    pack.add_graph(g);
    let mut world = ReferenceNarrativeWorld::new("world:constraints");
    for (person, available) in [("person:alice", true), ("person:guard", true), ("person:gone", false), ("person:bystander", true)] {
        world.add_entity(person, "person", available);
    }
    world.add_entity("loc:market", "location", true);
    world.set_belief("person:guard", "example:saw_the_theft", true);
    world.set_belief("person:alice", "example:saw_the_theft", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:constraints", "world:constraints", 1), pack, &world.capabilities).unwrap();

    let cases: [(Option<&str>, &str, Option<&str>, &str); 8] = [
        (None, "person:alice", Some("loc:market"), "ROLE_CONSTRAINT: missing context key accuser for role example:accuser"),
        // Spec 11: "A role definition shall specify entity type". A place named as the suspect, or a person as the
        // place, is the wrong entity type, whatever else holds of it.
        (Some("person:guard"), "loc:market", Some("loc:market"), "ROLE_CONSTRAINT: context role example:suspect entity loc:market is of the wrong entity type; the role takes person"),
        (Some("person:guard"), "person:alice", Some("person:bystander"), "ROLE_CONSTRAINT: context role example:place entity person:bystander is of the wrong entity type; the role takes location"),
        (Some("person:guard"), "person:alice", None, "ROLE_CONSTRAINT: missing context key place for role example:place"),
        (Some("person:guard"), "person:gone", Some("loc:market"), "ROLE_CONSTRAINT: context role example:suspect entity person:gone unavailable"),
        (Some("person:bystander"), "person:alice", Some("loc:market"), "ROLE_CONSTRAINT: context role example:accuser entity person:bystander lacks fact example:saw_the_theft"),
        (Some("person:alice"), "person:alice", Some("loc:market"), "ROLE_CONSTRAINT: role example:accuser must be distinct from example:suspect"),
        (Some("person:guard"), "person:alice", Some("loc:market"), "ACTIVATED"),
    ];
    for (accuser, suspect, place, reason) in cases {
        world.advance_tick(1);
        let payload = place.map_or(Value::map([]), |p| Value::map([("location", p.into())]));
        world.emit_event_with("example:theft_committed", accuser, vec![suspect.into()], payload);
        dom.process_epoch(&world, 16).unwrap();
        let decision = dom.activation_trace().last().unwrap();
        assert_eq!(decision.reason, reason, "accuser {accuser:?}, suspect {suspect}, place {place:?}");
        assert_eq!((decision.activated, dom.instances.len()), (reason == "ACTIVATED", usize::from(reason == "ACTIVATED")), "{reason}");
    }
}

/// An instance a trigger starts receives the event that started it (a node of it may wait for that very event).
/// That holds for an instance started in a later epoch because the budget refused it in the event's own, on the
/// index and on the full scan.
#[test]
fn an_instance_started_late_for_budget_has_the_event_that_started_it() {
    let json = r#"{
      "pack_id": "example:late", "version": "1", "schema_version": 2,
      "graphs": {"example:pursuit": {
        "roles": [{"id": "example:suspect", "entity_type": "person", "mode": "context", "context_key": "suspect"}],
        "nodes": [{"id": "example:pursue", "kind": "observe", "roles": ["example:suspect"],
                   "eligibility": {"op": "event_matched", "event_type": "example:theft_committed", "scope": "role", "role": "example:suspect"},
                   "outcomes": [{"id": "ok", "order": 1}]}],
        "completion_condition": {"op": "lit", "value": "false"},
        "activation_triggers": [{"id": "example:on_theft", "event_type": "example:theft_committed", "context_map": {"suspect": "$subject"}, "dedup_key": ["suspect"]}]
      }}
    }"#;
    for indexed in [true, false] {
        let mut world = ReferenceNarrativeWorld::new("world:late");
        for person in ["person:b", "person:c"] {
            world.add_entity(person, "person", true);
        }
        let mut cfg = DomainConfig::new("dom:late", "world:late", 1);
        cfg.indexed_routing = indexed;
        let mut dom = OmenDomain::create_domain(cfg, omen::load::content_pack(&nexus::json::parse(json).unwrap()).unwrap(), &world.capabilities).unwrap();
        world.advance_tick(1);
        world.emit_event_with("example:theft_committed", None, vec!["person:b".into()], Value::map([]));
        world.emit_event_with("example:theft_committed", None, vec!["person:c".into()], Value::map([]));
        let theft_by_c = world.events[1].event_id.clone();
        dom.process_epoch(&world, 1).unwrap();
        assert_eq!(dom.instances.len(), 1, "indexed: {indexed}");
        world.advance_tick(1);
        let r = dom.process_epoch(&world, 1).unwrap();
        assert_eq!((dom.instances.len(), r.occurrences_selected), (2, 1), "indexed: {indexed}: the pursuit of c starts, and c is pursued for the theft that started it");
        let late = dom.instances.values().find(|i| i.context["suspect"].as_str() == Some("person:c")).unwrap();
        assert_eq!(late.matched_events.iter().map(|m| m.event_id.clone()).collect::<Vec<_>>(), vec![theft_by_c], "indexed: {indexed}");
        assert!(late.seen_event_types.contains("example:theft_committed") && late.occurrences.len() == 1, "indexed: {indexed}");
        dom.check_invariants().unwrap();
    }
}

/// OM-01.T1 (spec 11: "A role definition shall specify entity type"; 11.1 step 4: "Apply type, availability, and
/// eligibility predicates"): a context role binds only an entity of its type. A trigger whose event names a place as
/// the suspect starts no instance, and its decision says why; an instance a host starts with a place as the suspect
/// binds nobody to the role, and the node waits with the reason.
#[test]
fn a_context_entity_of_the_wrong_type_is_not_bound_and_starts_nothing() {
    let mut context_map = BTreeMap::new();
    context_map.insert("suspect".to_string(), "$subject".to_string());
    context_map.insert("place".to_string(), "location".to_string());
    let trigger = GraphTrigger { id: "trigger:theft".into(), event_type: Some("example:theft_committed".into()), condition: None, context_map, max_instances: None, cooldown_ticks: 0, dedup_key: vec!["suspect".into()], priority: 0 };
    let mut pack = ContentPack::new("example:types", "1");
    pack.add_graph(inquiry_template_with_trigger(trigger));
    let mut world = ReferenceNarrativeWorld::new("world:types");
    world.add_entity("person:alice", "person", true);
    world.add_entity("loc:market", "location", true);
    world.add_entity("loc:docks", "location", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:types", "world:types", 1), pack, &world.capabilities).unwrap();

    world.advance_tick(1);
    world.emit_event_with("example:theft_committed", None, vec!["loc:docks".into()], Value::map([("location", "loc:market".into())]));
    dom.process_epoch(&world, 16).unwrap();
    assert!(dom.instances.is_empty(), "no instance starts for a location as the suspect");
    let decision = dom.activation_trace().last().unwrap();
    assert!(!decision.activated);
    assert_eq!(decision.reason, "ROLE_CONSTRAINT: context role example:suspect entity loc:docks is of the wrong entity type; the role takes person");

    // Started by a host, with the same context: the role is not bound and the node is not selected.
    let ctx = BTreeMap::from([("suspect".to_string(), Value::from("loc:docks")), ("place".to_string(), Value::from("loc:market"))]);
    let inst = dom.instantiate_graph("example:triggered_inquiry", ctx, "cmd:start").unwrap();
    let r = dom.process_epoch(&world, 16).unwrap();
    assert_eq!(r.occurrences_selected, 0);
    assert!(dom.instances[&inst].occurrences.is_empty());
    assert!(dom.instances[&inst].bindings.get("example:suspect").is_none());
    let why = r.deferred.iter().find(|(i, n, _)| *i == inst && n == "example:open_case").map(|(_, _, w)| w.clone()).unwrap();
    assert_eq!(why, "BINDING_UNAVAILABLE: context role example:suspect entity loc:docks is of the wrong entity type; the role takes person");
    // The right type binds.
    let ctx = BTreeMap::from([("suspect".to_string(), Value::from("person:alice")), ("place".to_string(), Value::from("loc:market"))]);
    let good = dom.instantiate_graph("example:triggered_inquiry", ctx, "cmd:good").unwrap();
    dom.process_epoch(&world, 16).unwrap();
    assert_eq!(dom.instances[&good].bindings["example:suspect"].entities, vec!["person:alice".to_string()]);
}

/// OM-01.T3: "The decision is explainable", after a load as before it (spec 23; 27.1). The activation decisions made
/// before a save, the refusals as well as the activations, are explained the same by the domain the checkpoint is
/// restored into, and the next decisions are added after them.
#[test]
fn the_activation_trace_survives_a_checkpoint() {
    let mut context_map = BTreeMap::new();
    context_map.insert("suspect".to_string(), "$subject".to_string());
    context_map.insert("place".to_string(), "location".to_string());
    let trigger = GraphTrigger { id: "trigger:theft".into(), event_type: Some("example:theft_committed".into()), condition: None, context_map, max_instances: Some(1), cooldown_ticks: 0, dedup_key: vec!["suspect".into()], priority: 0 };
    let pack = || {
        let mut pack = ContentPack::new("example:saved", "1");
        pack.add_graph(inquiry_template_with_trigger(trigger.clone()));
        pack
    };
    let mut world = ReferenceNarrativeWorld::new("world:saved");
    world.add_entity("person:alice", "person", true);
    world.add_entity("person:gone", "person", false);
    world.add_entity("loc:market", "location", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:saved", "world:saved", 1), pack(), &world.capabilities).unwrap();
    for suspect in ["person:alice", "person:gone", "person:alice", "loc:market"] {
        world.advance_tick(1);
        world.emit_event_with("example:theft_committed", None, vec![suspect.into()], Value::map([("location", "loc:market".into())]));
        dom.process_epoch(&world, 16).unwrap();
    }
    let reasons: Vec<String> = dom.explain_activation("example:triggered_inquiry").iter().map(|d| d.reason.clone()).collect();
    assert_eq!(reasons.len(), 4);
    assert_eq!(reasons[0], "ACTIVATED");
    assert_eq!(reasons[2], "TRIGGER_REPEAT_EXHAUSTED");
    let before: Vec<omen::ActivationDecision> = dom.activation_trace().to_vec();

    let saved = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("dom:saved", "world:saved", 1), pack(), &world.capabilities).unwrap();
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(restored.activation_trace(), &before[..], "every decision, refusals and activations, as before the save");
    assert_eq!(restored.explain_activation("example:triggered_inquiry"), dom.explain_activation("example:triggered_inquiry"));
    // The restored domain decides on from there, as the saved one does.
    world.advance_tick(1);
    world.emit_event_with("example:theft_committed", None, vec!["person:gone".into()], Value::map([("location", "loc:market".into())]));
    dom.process_epoch(&world, 16).unwrap();
    restored.process_epoch(&world, 16).unwrap();
    assert_eq!(restored.activation_trace(), dom.activation_trace());
    assert_eq!(restored.activation_trace().len(), 5);
}

/// How a test world answers for entity types: by listing the entities of each type (the trait's default reading of
/// `entities_of_type`), by saying it cannot say (a read that failed), or by declaring that it does not answer for
/// types at all (a host's own world may keep none; AGENTS.md rule 1, spec 20 "structured capability declarations").
enum Types {
    Listed(BTreeMap<String, Vec<String>>),
    CannotSay,
    NotAnswered,
}

/// A world that answers every question of the reference world except the entities of a type, which it answers as
/// `types` says.
struct TypesAsDeclared {
    inner: ReferenceNarrativeWorld,
    types: Types,
}

impl omen::WorldView for TypesAsDeclared {
    fn world_id(&self) -> &str { self.inner.world_id() }
    fn tick(&self) -> nexus::Tick { self.inner.tick() }
    fn revision(&self) -> u64 { self.inner.revision() }
    fn cursor(&self) -> u64 { self.inner.cursor() }
    fn capabilities(&self) -> std::collections::BTreeSet<String> { self.inner.capabilities() }
    fn entity_available(&self, entity_id: &str) -> Option<bool> { self.inner.entity_available(entity_id) }
    fn entity_attr(&self, entity_id: &str, key: &str) -> Option<Value> { self.inner.entity_attr(entity_id, key) }
    fn entities_of_type(&self, entity_type: &str) -> Vec<String> {
        match &self.types {
            Types::Listed(listed) => listed.get(entity_type).cloned().unwrap_or_default(),
            Types::CannotSay | Types::NotAnswered => Vec::new(),
        }
    }
    fn entity_type_answer(&self, entity_id: &str, entity_type: &str) -> omen::EntityTypeAnswer {
        match &self.types {
            Types::Listed(_) => omen::EntityTypeAnswer::from_listed(entity_id, &self.entities_of_type(entity_type)),
            Types::CannotSay => omen::EntityTypeAnswer::CannotSay,
            Types::NotAnswered => omen::EntityTypeAnswer::NotAnswered,
        }
    }
    fn relationship(&self, src: &str, dst: &str, dimension: &str) -> Option<i64> { self.inner.relationship(src, dst, dimension) }
    fn observer_knows(&self, observer_id: &str, fact_id: &str) -> Option<bool> { self.inner.observer_knows(observer_id, fact_id) }
    fn fact(&self, key: &str) -> Option<Value> { self.inner.fact(key) }
    fn events_since(&self, after_cursor: u64) -> Vec<nexus::Event> { self.inner.events_since(after_cursor) }
}

/// A world whose types are only listed: the default `WorldView::entity_type_answer`, nothing overridden.
struct ListsTypes {
    inner: ReferenceNarrativeWorld,
    listed: BTreeMap<String, Vec<String>>,
}

impl omen::WorldView for ListsTypes {
    fn world_id(&self) -> &str { self.inner.world_id() }
    fn tick(&self) -> nexus::Tick { self.inner.tick() }
    fn revision(&self) -> u64 { self.inner.revision() }
    fn cursor(&self) -> u64 { self.inner.cursor() }
    fn capabilities(&self) -> std::collections::BTreeSet<String> { self.inner.capabilities() }
    fn entity_available(&self, entity_id: &str) -> Option<bool> { self.inner.entity_available(entity_id) }
    fn entity_attr(&self, entity_id: &str, key: &str) -> Option<Value> { self.inner.entity_attr(entity_id, key) }
    fn entities_of_type(&self, entity_type: &str) -> Vec<String> { self.listed.get(entity_type).cloned().unwrap_or_default() }
    fn relationship(&self, src: &str, dst: &str, dimension: &str) -> Option<i64> { self.inner.relationship(src, dst, dimension) }
    fn observer_knows(&self, observer_id: &str, fact_id: &str) -> Option<bool> { self.inner.observer_knows(observer_id, fact_id) }
    fn fact(&self, key: &str) -> Option<Value> { self.inner.fact(key) }
    fn events_since(&self, after_cursor: u64) -> Vec<nexus::Event> { self.inner.events_since(after_cursor) }
}

/// The trigger of the theft template with the suspect's role taking `suspect_type`.
fn theft_pack(suspect_type: &str) -> ContentPack {
    let mut context_map = BTreeMap::new();
    context_map.insert("suspect".to_string(), "$subject".to_string());
    context_map.insert("place".to_string(), "location".to_string());
    let trigger = GraphTrigger { id: "trigger:theft".into(), event_type: Some("example:theft_committed".into()), condition: None, context_map, max_instances: None, cooldown_ticks: 0, dedup_key: vec!["suspect".into()], priority: 0 };
    let mut g = inquiry_template_with_trigger(trigger);
    g.roles.get_mut("example:suspect").unwrap().entity_type = suspect_type.into();
    let mut pack = ContentPack::new("example:typed", "1");
    pack.add_graph(g);
    pack
}

fn typed_world() -> ReferenceNarrativeWorld {
    let mut inner = ReferenceNarrativeWorld::new("world:typed");
    inner.add_entity("person:alice", "person", true);
    inner.add_entity("person:bob", "person", true);
    inner.add_entity("loc:market", "location", true);
    inner.advance_tick(1);
    inner.emit_event_with("example:theft_committed", None, vec!["person:alice".into()], Value::map([("location", "loc:market".into())]));
    inner
}

/// OM-01.T1, "valid contextual roles", when the world lists no entity of the role's type (spec 11: "A role definition
/// shall specify entity type"; 11.1 step 4: "Apply type, availability, and eligibility predicates"; 9.1: "An unknown
/// value shall not authorize a selection"). A world that lists persons and locations and no vessel says that the
/// person is not a vessel: the person fills no vessel role and nothing starts, with the reason in the trace. Only a
/// world that declares it does not answer for types (spec 20: "Use structured capability declarations for optional
/// operations"; rule 1) lets the role bind on what it does answer; a world that cannot say binds nothing.
#[test]
fn a_world_that_lists_no_entity_of_the_role_s_type_binds_none_and_only_a_world_that_does_not_answer_types_binds_without_it() {
    let caps = typed_world().capabilities.clone();
    let listed = BTreeMap::from([
        ("person".to_string(), vec!["person:alice".to_string(), "person:bob".to_string()]),
        ("location".to_string(), vec!["loc:market".to_string()]),
    ]);
    let run = |world: &dyn omen::WorldView, suspect_type: &str| {
        let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:typed", "world:typed", 1), theft_pack(suspect_type), &caps).unwrap();
        let r = dom.process_epoch(world, 16).unwrap();
        (dom, r.occurrences_selected)
    };

    // The verifier's case, with the trait's default answer: persons and locations listed, no vessel.
    let world = ListsTypes { inner: typed_world(), listed: listed.clone() };
    let (dom, selected) = run(&world, "example:vessel");
    assert_eq!((dom.instances.len(), selected), (0, 0), "a person fills no vessel role: {:?}", dom.activation_trace());
    let last = dom.activation_trace().last().unwrap();
    assert!(!last.activated);
    assert_eq!(last.reason, "ROLE_CONSTRAINT: context role example:suspect entity person:alice is of the wrong entity type; the role takes example:vessel");
    // The same world binds the person to a person role.
    let (dom, selected) = run(&world, "person");
    assert_eq!((dom.instances.len(), selected), (1, 1), "{:?}", dom.activation_trace());
    assert_eq!(dom.instances.values().next().unwrap().bindings["example:suspect"].entities, vec!["person:alice".to_string()]);
    // A world that lists persons and leaves this one out says it is not one.
    let world = ListsTypes { inner: typed_world(), listed: BTreeMap::from([("person".to_string(), vec!["person:bob".to_string()]), ("location".to_string(), vec!["loc:market".to_string()])]) };
    let (dom, _) = run(&world, "person");
    assert!(dom.instances.is_empty());
    assert_eq!(dom.activation_trace().last().unwrap().reason, "ROLE_CONSTRAINT: context role example:suspect entity person:alice is of the wrong entity type; the role takes person");
    // A world that lists nothing at all lists no location and no person either: nothing binds (the roles are checked
    // in id order, so the place is refused first).
    let world = ListsTypes { inner: typed_world(), listed: BTreeMap::new() };
    let (dom, _) = run(&world, "person");
    assert!(dom.instances.is_empty());
    assert_eq!(dom.activation_trace().last().unwrap().reason, "ROLE_CONSTRAINT: context role example:place entity loc:market is of the wrong entity type; the role takes location");

    // A world that cannot say (its read failed) authorizes nothing.
    let world = TypesAsDeclared { inner: typed_world(), types: Types::CannotSay };
    let (dom, _) = run(&world, "example:vessel");
    assert!(dom.instances.is_empty());
    assert_eq!(dom.activation_trace().last().unwrap().reason, "ROLE_CONSTRAINT: context role example:place entity loc:market is of an entity type the world cannot say; the role takes location");

    // A world that declares it does not answer for types binds the role on what it does answer, its availability.
    let world = TypesAsDeclared { inner: typed_world(), types: Types::NotAnswered };
    let (dom, selected) = run(&world, "example:vessel");
    assert_eq!((dom.instances.len(), selected), (1, 1), "{:?}", dom.activation_trace());
    assert_eq!(dom.instances.values().next().unwrap().bindings["example:suspect"].entities, vec!["person:alice".to_string()]);
    let world = TypesAsDeclared { inner: typed_world(), types: Types::Listed(listed) };
    let (dom, _) = run(&world, "example:vessel");
    assert!(dom.instances.is_empty(), "the same answers given as a list refuse the vessel role");
}

/// OM-01.T1 for a host-started instance (spec 11.1 step 2: "Resolve fixed, context, and inherited roles"): a world
/// that lists no vessel does not let a person fill a fixed vessel role, and the node waits with the reason.
#[test]
fn a_fixed_role_takes_no_entity_when_the_world_lists_none_of_its_type() {
    let mut g = GraphDef::new("example:fixed_vessel", 1);
    g.arcs.push("example:main".into());
    let mut ship = RoleDef::dynamic("example:ship", "example:vessel");
    ship.mode = RoleMode::Fixed("person:alice".into());
    ship.require_available = true;
    g.add_role(ship);
    let mut sail = NodeDef::new("example:sail", "example:main", NodeKind::Narrative);
    sail.roles = vec!["example:ship".into()];
    sail.eligibility = CondExpr::Lit(TriBool::True);
    sail.outcomes.push(OutcomeDef { id: "sailed".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] });
    g.add_node(sail);
    let mut pack = ContentPack::new("example:fixed", "1");
    pack.add_graph(g);
    let world = ListsTypes { inner: typed_world(), listed: BTreeMap::from([("person".to_string(), vec!["person:alice".to_string()])]) };
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:fixed", "world:typed", 1), pack, &world.inner.capabilities).unwrap();
    let inst = dom.instantiate_graph("example:fixed_vessel", BTreeMap::new(), "cmd:sail").unwrap();
    let r = dom.process_epoch(&world, 16).unwrap();
    assert_eq!(r.occurrences_selected, 0);
    assert!(dom.instances[&inst].bindings.get("example:ship").is_none(), "a person is not bound as the vessel");
    let why = r.deferred.iter().find(|(i, n, _)| *i == inst && n == "example:sail").map(|(_, _, w)| w.clone()).unwrap();
    assert_eq!(why, "BINDING_UNAVAILABLE: fixed role example:ship entity person:alice is of the wrong entity type; the role takes example:vessel");
}
