//! A recurring obligation (spec 10 repeat and correlation, 17 obligations and escalation): every tick opens a new
//! obligation. A matching world event that tick fulfils it. Otherwise its deadline escalation opens a gate, and a
//! fallback node asks the world to act, exactly once for that tick, then rearms. Neutral content: a weekly
//! inspection that a patrol normally makes, with a fallback inspection when it doesn't.

use nexus::Value;
use omen::logic::{CondExpr, TriBool};
use omen::provider::ReferenceNarrativeWorld;
use omen::schema::{EscalationStep, ObligationDef};
use omen::state::ObligationStatus;
use omen::{ContentPack, DomainConfig, GraphDef, NarrativeEffect, NodeDef, NodeKind, OmenDomain, OutcomeDef, RepeatPolicy};
use std::collections::BTreeMap;

const OBL: &str = "example:weekly_inspection";

fn every_tick() -> RepeatPolicy {
    RepeatPolicy { scope: Default::default(), max_count: 10_000, cooldown_ticks: 1, count_on_select: true }
}

fn always(id: &str, effects: Vec<NarrativeEffect>) -> OutcomeDef {
    OutcomeDef { id: id.into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects }
}

fn graph() -> ContentPack {
    let mut g = GraphDef::new("example:inspections", 1);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    g.add_obligation(ObligationDef {
        id: OBL.into(),
        open_on: "example:open_week".into(),
        permitted_dispositions: vec!["inspected".into(), "fallback".into()],
        deadline_ticks: 1,
        escalation: vec![EscalationStep { id: "late".into(), after_ticks: 1, urgency_delta: 0, target_node: None, activate_gate: Some("example:fallback_due".into()) }],
        closure_required: false,
    });
    let mut open = NodeDef::new("example:open_week", "arc", NodeKind::Narrative);
    open.repeat = every_tick();
    // The obligation definition's `open_on` opens one obligation each time this node is selected.
    open.outcomes = vec![always("opened", vec![])];
    g.add_node(open);

    let this_week = CondExpr::EventWithin { event_type: "example:inspected".into(), ticks: 0 };
    let mut met = NodeDef::new("example:inspected_this_week", "arc", NodeKind::Observe);
    met.repeat = every_tick();
    met.priority = 10;
    met.eligibility = CondExpr::All(vec![this_week.clone(), CondExpr::ObligationIs { obligation_def_id: OBL.into(), status: ObligationStatus::Open }]);
    met.outcomes = vec![always(
        "met",
        vec![
            NarrativeEffect::DisposeObligation { obligation_def_id: OBL.into(), disposition: "inspected".into(), terminal_status: ObligationStatus::Fulfilled },
            NarrativeEffect::ClearGate { gate_id: "example:fallback_due".into() },
        ],
    )];
    g.add_node(met);

    let mut fallback = NodeDef::new("example:fallback_inspection", "arc", NodeKind::WorldAction);
    fallback.repeat = every_tick();
    fallback.eligibility = CondExpr::All(vec![
        CondExpr::GateActive { gate_id: "example:fallback_due".into() },
        CondExpr::ObligationIs { obligation_def_id: OBL.into(), status: ObligationStatus::Open },
        CondExpr::Not(Box::new(this_week)),
    ]);
    fallback.start_effects = vec![
        NarrativeEffect::ClearGate { gate_id: "example:fallback_due".into() },
        NarrativeEffect::RequestWorldAction { action_type: "example:inspect".into(), actor_role: None, parameters: Value::map([("by", "fallback".into())]) },
    ];
    fallback.outcomes = vec![OutcomeDef {
        id: "carried_out".into(),
        when: CondExpr::RequestResultIs { expected: "completed".into() },
        order: Some(1),
        effects: vec![NarrativeEffect::DisposeObligation { obligation_def_id: OBL.into(), disposition: "fallback".into(), terminal_status: ObligationStatus::Fulfilled }],
    }];
    g.add_node(fallback);
    let mut pack = ContentPack::new("example:pack", "1");
    pack.add_graph(g);
    pack
}

#[test]
fn every_week_is_answered_once_by_the_event_or_by_one_fallback() {
    let mut w = ReferenceNarrativeWorld::new("w");
    w.advance_tick(1);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), graph(), &w.capabilities).unwrap();
    let inst = dom.instantiate_graph("example:inspections", BTreeMap::new(), "i1").unwrap();
    // Weeks 2..=7: the patrol inspects in weeks 2, 3 and 6 only.
    let patrol_weeks = [2, 3, 6];
    let mut fallback_requests = Vec::new();
    dom.process_epoch(&w, 100).unwrap();
    for week in 2..=7 {
        w.advance_tick(1);
        if patrol_weeks.contains(&week) {
            w.emit_event("example:inspected", Value::map([("by", "patrol".into())]));
        }
        dom.process_epoch(&w, 100).unwrap();
        for r in dom.read_pending_requests(Some("world")) {
            if fallback_requests.contains(&r.request_id) {
                continue;
            }
            fallback_requests.push(r.request_id.clone());
            // The world carries it out within the week.
            dom.submit_input(&format!("res:{}", r.request_id), "core:record_task_result", None, Value::map([("request_id", r.request_id.as_str().into()), ("status", "completed".into())])).unwrap();
        }
    }
    dom.process_epoch(&w, 100).unwrap();
    let obligations: Vec<_> = dom.instances[&inst].obligations.values().collect();
    let fulfilled_by = |d: &str| obligations.iter().filter(|o| o.disposition.as_deref() == Some(d)).count();
    assert_eq!(fulfilled_by("inspected"), 3, "{obligations:#?}");
    assert_eq!(fallback_requests.len(), 3, "one fallback for each week without an inspection: {fallback_requests:?}");
    assert_eq!(fulfilled_by("fallback"), 3);
    let open: Vec<_> = obligations.iter().filter(|o| o.status == ObligationStatus::Open).map(|o| (o.created_tick, o.obligation_id.clone())).collect();
    assert!(open.len() <= 1, "only the current week is open: {open:?}");
}
