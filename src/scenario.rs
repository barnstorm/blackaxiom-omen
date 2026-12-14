//! The neutral `example:inquiry` reference scenario (spec 29, AT-44) with all three regression paths:
//! 1. Cooperation succeeds -> `explained`
//! 2. Original witness unavailable -> substitute witness succeeds -> `explained`
//! 3. No witness available -> deadline policy resolves inquiry -> `impossible`

use crate::domain::{DomainConfig, OmenDomain};
use crate::logic::{CondExpr, TriBool};
use crate::provider::{ReferenceNarrativeWorld, WorldView};
use crate::schema::{
    ContentPack, ControlPolicy, EdgeDef, EdgeKind, EscalationStep, GraphDef, NarrativeEffect,
    NodeDef, NodeKind, ObligationDef, OutcomeDef, OutcomeGroupDef, RoleDef, RoleMode,
};
use crate::state::{InstanceStatus, ObligationStatus};
use nexus::{Result, Value};
use std::collections::BTreeMap;

pub fn inquiry_pack() -> ContentPack {
    let mut pack = ContentPack::new("example:inquiry_pack", "1.0.0");
    pack.required_capabilities.insert(nexus::cap::STATE_QUERY.into());
    pack.required_capabilities.insert(nexus::cap::HISTORY_READ.into());
    pack.required_capabilities.insert(nexus::cap::ACTION_SUBMIT.into());
    pack.required_capabilities.insert(nexus::cap::PRESENTATION_DISCLOSE.into());

    let mut g = GraphDef::new("example:inquiry", 1);
    g.arcs = vec!["example:investigation".into()];

    let mut reviewer = RoleDef::dynamic("example:reviewer", "individual");
    reviewer.mode = RoleMode::Context("reviewer_id".into());
    reviewer.replacement_allowed = false;
    g.add_role(reviewer);

    let mut witness = RoleDef::dynamic("example:witness", "individual");
    witness.distinct_from = vec!["example:reviewer".into()];
    witness.required_fact = Some("example:report_location".into());
    g.add_role(witness);

    // Obligation: account for missing report
    g.add_obligation(ObligationDef {
        id: "example:account_for_missing_report".into(),
        open_on: "example:open_inquiry".into(),
        permitted_dispositions: vec!["explained".into(), "unresolved_by_agreement".into(), "impossible".into()],
        deadline_ticks: 20,
        escalation: vec![
            EscalationStep { id: "esc:10".into(), after_ticks: 10, urgency_delta: 20, target_node: Some("example:reveal_report".into()), activate_gate: None },
            EscalationStep { id: "esc:20".into(), after_ticks: 20, urgency_delta: 0, target_node: None, activate_gate: Some("example:review_deadline".into()) },
        ],
        closure_required: true,
    });

    // 1. open_inquiry (Observe)
    let mut open = NodeDef::new("example:open_inquiry", "example:investigation", NodeKind::Observe);
    open.policy = ControlPolicy::Observational;
    open.eligibility = CondExpr::EventOccurred { event_type: "example:review_requested".into() };
    open.priority = 100;
    open.outcomes = vec![OutcomeDef {
        id: "opened".into(),
        when: CondExpr::Lit(TriBool::True),
        order: Some(1),
        effects: vec![NarrativeEffect::EstablishAssertion { proposition: "example:report_missing".into(), perspective: "institution".into() }],
    }];
    g.add_node(open);

    // 2. identify_witness
    let mut identify = NodeDef::new("example:identify_witness", "example:investigation", NodeKind::Narrative);
    identify.roles = vec!["example:reviewer".into(), "example:witness".into()];
    identify.priority = 80;
    identify.outcomes = vec![OutcomeDef {
        id: "identified".into(),
        when: CondExpr::Lit(TriBool::True),
        order: Some(1),
        effects: vec![],
    }];
    g.add_node(identify);
    g.add_edge(EdgeDef {
        id: "e:open_identify".into(),
        source_node: "example:open_inquiry".into(),
        target_node: "example:identify_witness".into(),
        source_outcome: Some("opened".into()),
        kind: EdgeKind::Requires,
        instance_scope: crate::schema::EdgeScope::Instance,
        correlation: None,
        token: None,
        urgency_delta: 0,
        obligation_status: None,
    });

    // 3. reveal_report (WorldAction)
    let mut reveal = NodeDef::new("example:reveal_report", "example:investigation", NodeKind::WorldAction);
    reveal.roles = vec!["example:reviewer".into(), "example:witness".into()];
    reveal.priority = 60;
    reveal.eligibility = CondExpr::All(vec![
        CondExpr::EntityAvailable { role: "example:witness".into() },
        CondExpr::ObserverKnows { observer_role: "example:witness".into(), fact_id: "example:report_location".into() },
        CondExpr::RelationshipAtLeast { source_role: "example:witness".into(), target_role: "example:reviewer".into(), dimension: "example:trust".into(), min_value: 60 },
    ]);
    reveal.start_effects = vec![NarrativeEffect::RequestWorldAction {
        action_type: "example:share_report".into(),
        actor_role: Some("example:witness".into()),
        parameters: Value::map([("fact", "example:report_location".into())]),
    }];
    reveal.outcomes = vec![
        OutcomeDef {
            id: "shared".into(),
            when: CondExpr::RequestResultIs { expected: "completed".into() },
            order: Some(1),
            effects: vec![NarrativeEffect::SupersedeAssertion {
                old_proposition: "example:report_missing".into(),
                new_proposition: "example:report_recovered".into(),
                perspective: "institution".into(),
            }],
        },
        OutcomeDef {
            id: "refused".into(),
            when: CondExpr::RequestResultIs { expected: "failed".into() },
            order: Some(2),
            effects: vec![],
        },
    ];
    g.add_node(reveal);
    g.add_edge(EdgeDef {
        id: "e:identify_reveal".into(),
        source_node: "example:identify_witness".into(),
        target_node: "example:reveal_report".into(),
        source_outcome: Some("identified".into()),
        kind: EdgeKind::Requires,
        instance_scope: crate::schema::EdgeScope::Instance,
        correlation: None,
        token: None,
        urgency_delta: 0,
        obligation_status: None,
    });

    // 4. publish_findings (Disclose — gated on audience acknowledgment, AT-30)
    let mut publish = NodeDef::new("example:publish_findings", "example:investigation", NodeKind::Disclose);
    publish.priority = 50;
    publish.eligibility = CondExpr::HasAssertion { proposition: "example:report_recovered".into() };
    publish.start_effects = vec![NarrativeEffect::RequestDisclosure {
        audience_id: "audience:public".into(),
        content_ref: "example:inquiry_findings".into(),
        parameters: Value::map([("status", "recovered".into())]),
    }];
    publish.outcomes = vec![OutcomeDef {
        id: "published".into(),
        when: CondExpr::RequestResultIs { expected: "completed".into() },
        order: Some(1),
        effects: vec![],
    }];
    g.add_node(publish);

    // 5. close_inquiry (explained) — shares exclusion key with review_deadline!
    let mut close = NodeDef::new("example:close_inquiry", "example:investigation", NodeKind::Narrative);
    close.priority = 40;
    close.exclusion_keys = vec!["inquiry:closure".into()];
    close.eligibility = CondExpr::AudienceDisclosed { audience_id: "audience:public".into(), content_ref: "example:inquiry_findings".into() };
    close.outcomes = vec![OutcomeDef {
        id: "explained".into(),
        when: CondExpr::Lit(TriBool::True),
        order: Some(1),
        effects: vec![NarrativeEffect::DisposeObligation {
            obligation_def_id: "example:account_for_missing_report".into(),
            disposition: "explained".into(),
            terminal_status: ObligationStatus::Fulfilled,
        }],
    }];
    g.add_node(close);

    // 6. review_deadline (impossible) — shares exclusion key with close_inquiry!
    let mut deadline = NodeDef::new("example:review_deadline", "example:investigation", NodeKind::Narrative);
    deadline.priority = 30;
    deadline.exclusion_keys = vec!["inquiry:closure".into()];
    deadline.eligibility = CondExpr::All(vec![
        CondExpr::GateActive { gate_id: "example:review_deadline".into() },
        CondExpr::ObligationIs { obligation_def_id: "example:account_for_missing_report".into(), status: ObligationStatus::Open },
    ]);
    deadline.outcomes = vec![OutcomeDef {
        id: "impossible".into(),
        when: CondExpr::Lit(TriBool::True),
        order: Some(1),
        effects: vec![NarrativeEffect::DisposeObligation {
            obligation_def_id: "example:account_for_missing_report".into(),
            disposition: "impossible".into(),
            terminal_status: ObligationStatus::Broken,
        }],
    }];
    g.add_node(deadline);

    g.outcome_groups.push(OutcomeGroupDef {
        id: "example:inquiry_resolution".into(),
        min_count: 1,
        max_count: 1,
        member_outcomes: vec![
            ("example:close_inquiry".into(), "explained".into()),
            ("example:review_deadline".into(), "impossible".into()),
        ],
        resolution_scope: crate::schema::ResolutionScope::Instance,
        deadline_ticks: None,
        fallback: crate::schema::MilestoneFallback::Record,
    });

    pack.add_graph(g);
    pack
}

fn setup_world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("inquiry_world");
    w.add_entity("person:reviewer", "individual", true);
    w.add_entity("person:w1", "individual", true);
    w.add_entity("person:w2", "individual", true);
    w.add_entity("person:w3", "individual", true);
    for witness in ["person:w1", "person:w2", "person:w3"] {
        w.set_belief(witness, "example:report_location", true);
        w.set_relationship(witness, "person:reviewer", "example:trust", 80);
    }
    w.emit_event("example:review_requested", Value::map([]));
    w
}

/// Path 1: Cooperation succeeds -> witness reveals report -> findings disclosed -> inquiry resolved as `explained`.
pub fn run_path_cooperation() -> Result<Value> {
    let world = setup_world();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:1", "inquiry_world", 1), inquiry_pack(), &world.capabilities())?;
    let inst = dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), "person:reviewer".into())]), "cmd:inst")?;
    dom.process_epoch(&world, 10)?;

    // Reveal report request is pending
    let reqs = dom.read_pending_requests(Some("world"));
    assert_eq!(reqs.len(), 1);
    dom.submit_input("cmd:reveal_done", "core:record_task_result", None, Value::map([("request_id", reqs[0].request_id.as_str().into()), ("status", "completed".into())]))?;
    dom.process_epoch(&world, 10)?;

    // Disclosure request is pending; until acknowledged, inquiry cannot close
    let disc = dom.read_pending_requests(Some("disclosure"));
    assert_eq!(disc.len(), 1);
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Running);
    dom.submit_input("cmd:disc_ack", "core:acknowledge_disclosure", None, Value::map([("request_id", disc[0].request_id.as_str().into())]))?;
    dom.process_epoch(&world, 10)?;

    assert_eq!(dom.instances[&inst].status, InstanceStatus::Resolved);
    assert_eq!(dom.instances[&inst].terminal_outcome.as_deref(), Some("explained"));
    dom.check_invariants()?;
    Ok(Value::map([("outcome", "explained".into()), ("hash", dom.state_hash().as_str().into())]))
}

/// Path 2: Original witness (person:w1) becomes unavailable before identification -> substitute witness (person:w2) succeeds.
pub fn run_path_substitute_witness() -> Result<Value> {
    let mut world = setup_world();
    world.set_available("person:w1", false);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:2", "inquiry_world", 1), inquiry_pack(), &world.capabilities())?;
    let inst = dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), "person:reviewer".into())]), "cmd:inst")?;
    dom.process_epoch(&world, 10)?;

    assert_eq!(dom.instances[&inst].bindings["example:witness"].entities, vec!["person:w2".to_string()]);
    let req = dom.read_pending_requests(Some("world"))[0].request_id.clone();
    dom.submit_input("cmd:r", "core:record_task_result", None, Value::map([("request_id", req.as_str().into()), ("status", "completed".into())]))?;
    dom.process_epoch(&world, 10)?;
    let disc = dom.read_pending_requests(Some("disclosure"))[0].request_id.clone();
    dom.submit_input("cmd:d", "core:acknowledge_disclosure", None, Value::map([("request_id", disc.as_str().into())]))?;
    dom.process_epoch(&world, 10)?;

    assert_eq!(dom.instances[&inst].status, InstanceStatus::Resolved);
    assert_eq!(dom.instances[&inst].terminal_outcome.as_deref(), Some("explained"));
    dom.check_invariants()?;
    Ok(Value::map([("witness", "person:w2".into()), ("outcome", "explained".into())]))
}

/// Path 3: No witness available -> escalation triggers review_deadline at tick 20 -> resolved as `impossible`.
pub fn run_path_deadline_impossible() -> Result<Value> {
    let mut world = setup_world();
    for w in ["person:w1", "person:w2", "person:w3"] {
        world.set_available(w, false);
    }
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:3", "inquiry_world", 1), inquiry_pack(), &world.capabilities())?;
    let inst = dom.instantiate_graph("example:inquiry", BTreeMap::from([("reviewer_id".into(), "person:reviewer".into())]), "cmd:inst")?;
    dom.process_epoch(&world, 10)?;
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Running);

    world.advance_tick(20);
    dom.process_epoch(&world, 10)?;
    assert_eq!(dom.instances[&inst].status, InstanceStatus::Resolved);
    assert_eq!(dom.instances[&inst].terminal_outcome.as_deref(), Some("impossible"));
    dom.check_invariants()?;
    Ok(Value::map([("outcome", "impossible".into()), ("tick", world.tick.into())]))
}
