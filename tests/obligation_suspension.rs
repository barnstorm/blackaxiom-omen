//! Spec 17: "Obligation states: \`open\`, \`suspended\`, \`fulfilled\`, \`broken\`, \`waived\`, \`invalidated\`." and "A graph shall
//! not complete while a required obligation remains open or suspended." An obligation is suspended and resumed by
//! command (spec 22.1: administrative obligation control); while it is suspended its deadline and escalations wait.
//! OM-R04.T4 ("every normative ... lifecycle ... state is exercised by an assertion").
//! Before: \`ObligationStatus::Suspended\` was never assigned and there was no input to assign it.

use nexus::{ErrorCode, Value};
use omen::{ContentPack, DomainConfig, InstanceStatus, ObligationStatus, OmenDomain, ReferenceNarrativeWorld};
use std::collections::BTreeMap;

/// Lent at tick 1, due three ticks later (tick 4), pressed at two ticks; the deadline lapses the debt, broken.
const LAPSES: &str = r#"{
  "nodes": [
    {"id": "example:lend", "kind": "narrative", "outcomes": [{"id": "ok", "order": 1}]},
    {"id": "example:collect", "kind": "narrative", "eligibility": {"op": "event_occurred", "event_type": "example:never"}, "outcomes": [{"id": "ok", "order": 1}]},
    {"id": "example:wait", "kind": "narrative",
     "eligibility": {"op": "obligation_is", "obligation": "example:debt", "status": "suspended"},
     "outcomes": [{"id": "ok", "order": 1}]}
  ],
  "obligations": [
    {"id": "example:debt", "open_on": "example:lend", "permitted_dispositions": ["repaid", "lapsed", "forgiven"],
     "deadline_ticks": 3, "deadline_disposition": {"disposition": "lapsed", "status": "broken"},
     "escalation": [{"id": "example:press", "after_ticks": 2, "urgency_delta": 20, "target_node": "example:collect"}],
     "closure_required": true}
  ]
}"#;

fn pack() -> ContentPack {
    let mut pack = ContentPack::new("example:loans", "1");
    pack.schema_version = 2;
    pack.add_graph(omen::load::parse_graph_def("example:loan", &nexus::json::parse(LAPSES).unwrap()).unwrap());
    pack
}

struct Rig {
    w: ReferenceNarrativeWorld,
    dom: OmenDomain,
    inst: String,
}

impl Rig {
    fn new() -> Self {
        let w = ReferenceNarrativeWorld::new("w");
        let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(), &w.capabilities).unwrap();
        let inst = dom.instantiate_graph("example:loan", BTreeMap::new(), "start").unwrap();
        Rig { w, dom, inst }
    }

    fn tick(&mut self) {
        self.w.advance_tick(1);
        self.dom.process_epoch(&self.w, 16).unwrap();
        self.dom.check_invariants().unwrap();
    }

    fn command(&mut self, cmd: &str, kind: &str) -> nexus::Result<nexus::Receipt> {
        let r = self.dom.submit_input(cmd, kind, None, Value::map([("instance_id", self.inst.as_str().into()), ("obligation_def_id", "example:debt".into())]));
        if r.is_ok() {
            self.dom.check_invariants().unwrap();
        }
        r
    }

    fn debt(&self) -> omen::ObligationRecord {
        self.dom.instances[&self.inst].obligations.values().next().unwrap().clone()
    }

    fn events(&self, kind: &str) -> Vec<omen::NarrativeEvent> {
        self.dom.journal.iter().filter(|e| e.event_type == kind).cloned().collect()
    }

    fn urgency(&self) -> Option<i64> {
        self.dom.instances[&self.inst].urgency_adjustments.get("example:collect").copied()
    }
}

#[test]
fn a_suspended_obligation_holds_its_deadline_and_escalations_and_blocks_completion_until_resumed() {
    let mut rig = Rig::new();
    rig.tick(); // tick 1: lent
    assert_eq!((rig.debt().status, rig.debt().deadline_tick), (ObligationStatus::Open, 4));
    rig.tick(); // tick 2
    rig.command("cmd:hold", "core:suspend_obligation").unwrap();
    assert_eq!(rig.debt().status, ObligationStatus::Suspended);
    let suspended = rig.events("obligation.suspended");
    assert_eq!(suspended.len(), 1);
    assert_eq!(suspended[0].payload.get("obligation_id").and_then(Value::as_str), Some(rig.debt().obligation_id.as_str()));
    // A node can wait for the state (spec 9.2: obligation status family).
    rig.tick();
    assert!(rig.dom.instances[&rig.inst].occurrences.values().any(|o| o.node_id == "example:wait"), "obligation_is suspended holds");
    // Past the deadline (tick 4) and the escalation (tick 3) by a long way: nothing fires while suspended.
    for _ in 4..=9 {
        rig.tick();
    }
    assert_eq!(rig.debt().status, ObligationStatus::Suspended);
    assert_eq!((rig.debt().deadline_expired_tick, rig.urgency()), (None, None), "no deadline, no escalation, while suspended");
    assert!(rig.events("obligation.deadline_expired").is_empty() && rig.events("obligation.escalated").is_empty());
    assert_eq!(rig.dom.instances[&rig.inst].status, InstanceStatus::Running, "a required obligation that is suspended blocks completion");

    // Resumed at tick 9: the deadline, passed meanwhile, is read in the next epoch, once.
    rig.command("cmd:release", "core:resume_obligation").unwrap();
    assert_eq!(rig.debt().status, ObligationStatus::Open);
    assert_eq!(rig.events("obligation.resumed").len(), 1);
    assert_eq!(rig.dom.instances[&rig.inst].status, InstanceStatus::Running);
    rig.tick();
    assert_eq!((rig.debt().status, rig.debt().disposition.as_deref(), rig.debt().deadline_expired_tick), (ObligationStatus::Broken, Some("lapsed"), Some(10)));
    assert_eq!(rig.urgency(), Some(20), "the escalation step due long ago applies once, now");
    assert_eq!((rig.events("obligation.deadline_expired").len(), rig.events("obligation.escalated").len()), (1, 1));
    assert_eq!(rig.dom.instances[&rig.inst].status, InstanceStatus::Resolved);
    rig.tick();
    assert_eq!((rig.events("obligation.deadline_expired").len(), rig.events("obligation.escalated").len(), rig.events("obligation.disposed").len()), (1, 1, 1));
}

#[test]
fn a_suspended_obligation_is_disposed_by_authority_and_the_commands_refuse_what_the_state_does_not_permit() {
    let mut rig = Rig::new();
    rig.tick();
    let hash = rig.dom.state_hash();
    // Open: it cannot be resumed.
    let err = rig.command("cmd:r0", "core:resume_obligation").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidTransition, "{err:?}");
    assert_eq!(rig.dom.state_hash(), hash, "a refused input changes nothing");
    rig.command("cmd:s1", "core:suspend_obligation").unwrap();
    // Suspended: it cannot be suspended again.
    let hash = rig.dom.state_hash();
    assert_eq!(rig.command("cmd:s2", "core:suspend_obligation").unwrap_err().code, ErrorCode::InvalidTransition);
    // An unknown instance and an obligation the instance has not got.
    let err = rig.dom.submit_input("cmd:u", "core:suspend_obligation", None, Value::map([("instance_id", "instance:999".into()), ("obligation_def_id", "example:debt".into())])).unwrap_err();
    assert_eq!(err.code, ErrorCode::UnknownReference);
    let err = rig.dom.submit_input("cmd:n", "core:resume_obligation", None, Value::map([("instance_id", rig.inst.as_str().into()), ("obligation_def_id", "example:nothing".into())])).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidTransition);
    assert_eq!(rig.dom.state_hash(), hash);
    // Authority disposes of a suspended obligation: it ends, the graph completes.
    rig.dom
        .submit_input("cmd:forgive", "core:dispose_obligation", None, Value::map([("instance_id", rig.inst.as_str().into()), ("obligation_def_id", "example:debt".into()), ("disposition", "forgiven".into()), ("status", "waived".into())]))
        .unwrap();
    assert_eq!((rig.debt().status, rig.debt().disposition.as_deref()), (ObligationStatus::Waived, Some("forgiven")));
    rig.tick();
    assert_eq!(rig.dom.instances[&rig.inst].status, InstanceStatus::Resolved);
    // A terminal obligation cannot be suspended, and an ended instance takes no obligation command.
    assert_eq!(rig.command("cmd:late", "core:suspend_obligation").unwrap_err().code, ErrorCode::InvalidTransition);
}

#[test]
fn a_suspended_obligation_survives_a_save_and_restore_and_runs_on_as_the_unbroken_run_does() {
    let mut rig = Rig::new();
    rig.tick();
    rig.tick();
    rig.command("cmd:hold", "core:suspend_obligation").unwrap();
    rig.tick();
    let cp = rig.dom.export_checkpoint();
    let mut back = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(), &rig.w.capabilities).unwrap();
    back.restore_checkpoint(&cp).unwrap();
    back.check_invariants().unwrap();
    assert_eq!(back.state_hash(), rig.dom.state_hash());
    let restored = back.instances[&rig.inst].obligations.values().next().unwrap();
    assert_eq!((restored.status, restored.deadline_tick, restored.deadline_expired_tick), (ObligationStatus::Suspended, 4, None));
    assert_eq!(back.journal.iter().filter(|e| e.event_type == "obligation.suspended").count(), 1);
    // Both go on: ticks pass with nothing happening, then it is resumed and the deadline is read.
    let mut w = rig.w.clone();
    for _ in 0..5 {
        w.advance_tick(1);
        back.process_epoch(&w, 16).unwrap();
        rig.tick();
    }
    assert_eq!(back.state_hash(), rig.dom.state_hash());
    assert_eq!(back.instances[&rig.inst].obligations.values().next().unwrap().status, ObligationStatus::Suspended);
    let p = Value::map([("instance_id", rig.inst.as_str().into()), ("obligation_def_id", "example:debt".into())]);
    back.submit_input("cmd:release", "core:resume_obligation", None, p).unwrap();
    rig.command("cmd:release", "core:resume_obligation").unwrap();
    w.advance_tick(1);
    back.process_epoch(&w, 16).unwrap();
    rig.tick();
    assert_eq!(back.state_hash(), rig.dom.state_hash());
    assert_eq!(back.instances[&rig.inst].obligations.values().next().unwrap().status, ObligationStatus::Broken);
    assert_eq!(back.instances[&rig.inst].status, InstanceStatus::Resolved);
}
