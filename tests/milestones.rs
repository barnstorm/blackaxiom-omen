//! Spec 7.1 and 13: "A graph may define required terminal outcome groups. Each group shall specify its minimum and
//! maximum accepted outcome count, eligible member outcomes, and resolution scope. A graph shall reach \`resolved\`
//! only when its completion condition is true and required groups and obligations satisfy their declared terminal
//! policies." and "If no permitted resolution is available, record \`MILESTONE_BLOCKED\`. Do not manufacture a world
//! event." Instance state \`failed\` (spec 7.2). OM-R04.T4.
//! Before: a group's counts were read when the completion condition was, \`resolution_scope\` was refused UNSUPPORTED,
//! nothing recorded a group that could no longer be met, and no instance was ever \`failed\`.

use nexus::{json, ErrorCode, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, ContentPack, DomainConfig, InstanceStatus, MilestoneFallback, OccurrenceStatus, OmenDomain, RequestStatus, ResolutionScope};
use std::collections::BTreeMap;

fn pack_with(nodes: &str, extra: &str) -> nexus::Result<ContentPack> {
    let text = format!(r#"{{"pack_id": "t:pack", "graphs": {{"t:g": {{"nodes": {nodes}{extra}}}}}}}"#);
    load::content_pack(&json::parse(&text).expect("test JSON parses"))
}

/// A node that resolves at once when the fact go:<name> is true with the outcome the fact ans:<name> names.
fn step(name: &str, extra: &str) -> String {
    format!(
        r#"{{"id": "t:{name}", "eligibility": {{"op": "fact_equals", "key": "go:{name}", "value": true}}{extra},
            "outcomes": [{{"id": "yes", "when": {{"op": "fact_equals", "key": "ans:{name}", "value": "yes"}}, "order": 1}},
                         {{"id": "no", "when": {{"op": "fact_equals", "key": "ans:{name}", "value": "no"}}, "order": 2}},
                         {{"id": "done", "when": {{"op": "lit", "value": "true"}}, "order": 3}}]}}"#
    )
}

/// A node that asks the world and waits for its answer.
fn waiting(name: &str, extra: &str) -> String {
    format!(
        r#"{{"id": "t:{name}", "kind": "world_action", "eligibility": {{"op": "fact_equals", "key": "go:{name}", "value": true}}{extra},
            "start_effects": [{{"type": "request_world_action", "action": "t:act"}}],
            "outcomes": [{{"id": "yes", "when": {{"op": "request_result_is", "value": "completed"}}, "order": 1}},
                         {{"id": "no", "when": {{"op": "request_result_is", "value": "failed"}}, "order": 2}}]}}"#
    )
}

fn group(id: &str, min: usize, max: usize, members: &[(&str, &str)], extra: &str) -> String {
    let members: Vec<String> = members.iter().map(|(n, o)| format!(r#"{{"node": "t:{n}", "outcome": "{o}"}}"#)).collect();
    format!(r#"{{"id": "t:{id}", "min_count": {min}, "max_count": {max}, "members": [{}]{extra}}}"#, members.join(", "))
}

fn t() -> Value {
    true.into()
}

struct Rig {
    w: ReferenceNarrativeWorld,
    dom: OmenDomain,
    insts: Vec<String>,
    p: ContentPack,
}

impl Rig {
    fn new(p: ContentPack, instances: usize) -> Self {
        let w = ReferenceNarrativeWorld::new("w");
        let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p.clone(), &w.capabilities()).expect("valid pack");
        let insts = (0..instances).map(|i| dom.instantiate_graph("t:g", BTreeMap::new(), &format!("cmd:start{i}")).unwrap()).collect();
        Rig { w, dom, insts, p }
    }

    fn tick(&mut self, facts: &[(&str, Value)]) -> omen::EpochResult {
        for (k, v) in facts {
            self.w.set_fact(k, v.clone());
        }
        self.w.advance_tick(1);
        let r = self.dom.process_epoch(&self.w, 10).unwrap();
        self.dom.check_invariants().unwrap();
        r
    }

    fn status(&self, i: usize) -> InstanceStatus {
        self.dom.instances[&self.insts[i]].status
    }

    fn events(&self, kind: &str) -> Vec<omen::NarrativeEvent> {
        self.dom.journal.iter().filter(|e| e.event_type == kind).cloned().collect()
    }

    fn restored(&self) -> OmenDomain {
        let mut back = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), self.p.clone(), &self.w.capabilities()).unwrap();
        back.restore_checkpoint(&self.dom.export_checkpoint()).unwrap();
        assert_eq!(back.state_hash(), self.dom.state_hash());
        back.check_invariants().unwrap();
        back
    }
}

#[test]
fn the_loader_reads_resolution_scope_and_fallback_and_refuses_what_it_cannot() {
    let nodes = format!("[{}]", step("a", ""));
    let build = |extra: &str| pack_with(&nodes, &format!(r#", "outcome_groups": [{}]"#, group("grp", 1, 1, &[("a", "yes")], extra)));
    let g = |p: &ContentPack| p.graphs["t:g"].outcome_groups[0].clone();
    let p = build("").unwrap();
    assert_eq!((g(&p).resolution_scope, g(&p).fallback), (ResolutionScope::Instance, MilestoneFallback::Record));
    for (text, scope) in [("instance", ResolutionScope::Instance), ("arc", ResolutionScope::Arc), ("graph", ResolutionScope::Graph)] {
        assert_eq!(g(&build(&format!(r#", "resolution_scope": "{text}""#)).unwrap()).resolution_scope, scope);
    }
    assert_eq!(g(&build(r#", "fallback": "fail""#).unwrap()).fallback, MilestoneFallback::Fail);
    assert_eq!(g(&build(r#", "fallback": "record""#).unwrap()).fallback, MilestoneFallback::Record);
    assert_eq!(g(&build(r#", "fallback": {"set_gate": "t:plan_b"}"#).unwrap()).fallback, MilestoneFallback::SetGate { gate_id: "t:plan_b".into() });
    for bad in [r#", "resolution_scope": "world""#, r#", "resolution_scope": 2"#, r#", "fallback": "explode""#, r#", "fallback": {"gate": "x"}"#, r#", "fallback": {"set_gate": 3}"#, r#", "fallback": 1"#] {
        let err = build(bad).expect_err(bad);
        assert_eq!(err.code, ErrorCode::InvalidSchema, "{bad}: {err:?}");
        assert!(err.message.contains("t:grp"), "{bad}: the group is named: {}", err.message);
    }
}

#[test]
fn a_graph_resolves_only_when_a_required_group_has_a_count_within_its_bounds() {
    let nodes = format!("[{}, {}, {}]", step("a", ""), step("b", ""), step("c", ""));
    let p = pack_with(&nodes, &format!(r#", "outcome_groups": [{}]"#, group("two", 2, 2, &[("a", "yes"), ("b", "yes"), ("c", "yes")], ""))).unwrap();
    let mut rig = Rig::new(p, 1);
    rig.tick(&[("go:a", t()), ("ans:a", "yes".into())]);
    assert_eq!(rig.status(0), InstanceStatus::Running, "one of the two it needs");
    // b ends with an outcome that is not a member's: the count stays at 1, and c can still be the second.
    rig.tick(&[("go:b", t()), ("ans:b", "no".into())]);
    assert_eq!(rig.status(0), InstanceStatus::Running);
    assert!(rig.events("graph.milestone_blocked").is_empty(), "c has not run: the group is not blocked");
    rig.tick(&[("go:c", t()), ("ans:c", "yes".into())]);
    assert_eq!(rig.status(0), InstanceStatus::Resolved, "two members' outcomes: within 2..=2");
    assert_eq!(rig.events("graph.resolved").len(), 1);
    assert!(rig.events("graph.milestone_blocked").is_empty());
    rig.restored();
}

#[test]
fn a_group_with_more_outcomes_than_its_maximum_is_blocked_because_they_cannot_be_taken_back() {
    // The completion condition is false, so the instance runs on: a and b both end with a member outcome in one epoch.
    let nodes = format!("[{}, {}]", step("a", ""), step("b", ""));
    let p = pack_with(&nodes, &format!(r#", "completion_condition": {{"op": "lit", "value": "false"}}, "outcome_groups": [{}]"#, group("one", 1, 1, &[("a", "yes"), ("b", "yes")], ""))).unwrap();
    let mut rig = Rig::new(p, 1);
    rig.tick(&[("go:a", t()), ("go:b", t()), ("ans:a", "yes".into()), ("ans:b", "yes".into())]);
    let blocked = rig.events("graph.milestone_blocked");
    assert_eq!(blocked.len(), 1);
    let pl = &blocked[0].payload;
    assert_eq!(pl.get("code").and_then(Value::as_str), Some("MILESTONE_BLOCKED"));
    assert_eq!(pl.get("group_id").and_then(Value::as_str), Some("t:one"));
    assert_eq!((pl.get("count").and_then(Value::as_int), pl.get("min_count").and_then(Value::as_int), pl.get("max_count").and_then(Value::as_int)), (Some(2), Some(1), Some(1)));
    assert_eq!(rig.status(0), InstanceStatus::Running, "the default fallback records it");
    assert!(rig.dom.instances[&rig.insts[0]].blocked_milestones.contains("t:one"));
}

#[test]
fn a_group_nothing_can_resolve_is_milestone_blocked_once_and_not_while_a_member_can_still_end_with_its_outcome() {
    let nodes = format!("[{}, {}]", step("a", ""), waiting("b", ""));
    let p = pack_with(&nodes, &format!(r#", "outcome_groups": [{}]"#, group("one", 1, 1, &[("a", "yes"), ("b", "yes")], ""))).unwrap();
    let mut rig = Rig::new(p, 1);
    // a ends with a non-member outcome and can run no more; b's conditions have not held: b can still happen.
    rig.tick(&[("go:a", t()), ("ans:a", "no".into())]);
    assert!(rig.events("graph.milestone_blocked").is_empty(), "b is waiting for its conditions: a permitted resolution is available");
    // b is selected and in flight: it may still end with yes.
    rig.tick(&[("go:b", t())]);
    assert!(rig.events("graph.milestone_blocked").is_empty(), "b is in flight");
    assert_eq!(rig.dom.instances[&rig.insts[0]].occurrences.values().filter(|o| o.node_id == "t:b" && o.status == OccurrenceStatus::Active).count(), 1);
    // b ends with the other outcome: nothing is left.
    let occ = rig.dom.instances[&rig.insts[0]].occurrences.values().find(|o| o.node_id == "t:b").unwrap().clone();
    rig.dom.submit_input("cmd:b", "core:record_task_result", None, Value::map([("request_id", occ.request_ids[0].as_str().into()), ("status", "failed".into())])).unwrap();
    rig.tick(&[("go:b", false.into())]);
    let blocked = rig.events("graph.milestone_blocked");
    assert_eq!(blocked.len(), 1);
    assert_eq!(blocked[0].payload.get("count").and_then(Value::as_int), Some(0));
    assert_eq!(blocked[0].payload.get("fallback").and_then(Value::as_str), Some("record"));
    assert_eq!(blocked[0].instance_id, rig.insts[0]);
    assert_eq!(rig.status(0), InstanceStatus::Running);
    // Once: more epochs record nothing more; the record survives a restore, and the restored domain does not repeat it.
    rig.tick(&[]);
    rig.tick(&[]);
    assert_eq!(rig.events("graph.milestone_blocked").len(), 1);
    let mut back = rig.restored();
    back.process_epoch(&rig.w, 10).unwrap();
    rig.dom.process_epoch(&rig.w, 10).unwrap();
    assert_eq!(back.state_hash(), rig.dom.state_hash());
    assert_eq!(back.journal.iter().filter(|e| e.event_type == "graph.milestone_blocked").count(), 1);
    assert!(back.instances[&rig.insts[0]].blocked_milestones.contains("t:one"));
}

#[test]
fn the_fallback_sets_a_gate_for_authored_nodes_to_take_over_or_fails_the_instance() {
    // set_gate: an authored fallback node waits on the gate.
    let plan_b = r#"{"id": "t:plan_b", "eligibility": {"op": "gate_active", "gate_id": "t:fallback"}, "outcomes": [{"id": "rescued", "when": {"op": "lit", "value": "true"}}]}"#;
    let nodes = format!("[{}, {plan_b}]", step("a", ""));
    let extra = format!(r#", "outcome_groups": [{}]"#, group("one", 1, 1, &[("a", "yes"), ("plan_b", "rescued")], r#", "fallback": {"set_gate": "t:fallback"}"#));
    let mut rig = Rig::new(pack_with(&nodes, &extra).unwrap(), 1);
    rig.tick(&[("go:a", t()), ("ans:a", "no".into())]);
    // plan_b is a member too and can still run: this is not blocked. Without it as a member the gate is the way out.
    assert!(rig.events("graph.milestone_blocked").is_empty());
    let nodes = format!("[{}, {plan_b}]", step("a", ""));
    let extra = format!(r#", "outcome_groups": [{}]"#, group("one", 1, 1, &[("a", "yes")], r#", "fallback": {"set_gate": "t:fallback"}"#));
    let mut rig2 = Rig::new(pack_with(&nodes, &extra).unwrap(), 1);
    assert!(rig.events("graph.milestone_blocked").is_empty());
    assert_eq!(rig.status(0), InstanceStatus::Running);
    rig2.tick(&[("go:a", t()), ("ans:a", "no".into())]);
    assert_eq!(rig2.events("graph.milestone_blocked").len(), 1);
    assert!(rig2.dom.instances[&rig2.insts[0]].active_gates.contains("t:fallback"), "the gate is set");
    rig2.tick(&[]);
    let occ: Vec<_> = rig2.dom.instances[&rig2.insts[0]].occurrences.values().filter(|o| o.node_id == "t:plan_b").collect();
    assert_eq!(occ.len(), 1, "the authored fallback node took over");
    assert_eq!(occ[0].outcome_id.as_deref(), Some("rescued"));
    assert_eq!(rig2.status(0), InstanceStatus::Running, "setting a gate does not end the instance");

    // fail: the instance fails, what it has in flight is invalidated, and it takes no new selection.
    let nodes = format!("[{}, {}, {}]", step("a", ""), waiting("w", ""), step("late", ""));
    let extra = format!(r#", "outcome_groups": [{}]"#, group("one", 1, 1, &[("a", "yes")], r#", "fallback": "fail""#));
    let mut rig = Rig::new(pack_with(&nodes, &extra).unwrap(), 2);
    rig.tick(&[("go:w", t())]);
    let w_occ: Vec<omen::Occurrence> = rig.insts.iter().map(|i| rig.dom.instances[i].occurrences.values().find(|o| o.node_id == "t:w").unwrap().clone()).collect();
    assert!(w_occ.iter().all(|o| o.status == OccurrenceStatus::Active));
    // a ends "no" in both instances: both are blocked and fail.
    rig.tick(&[("go:a", t()), ("ans:a", "no".into())]);
    for i in 0..2 {
        assert_eq!(rig.status(i), InstanceStatus::Failed);
        let inst = &rig.dom.instances[&rig.insts[i]];
        let w = inst.occurrences.values().find(|o| o.node_id == "t:w").unwrap();
        assert_eq!(w.status, OccurrenceStatus::Invalidated, "in flight when the milestone was lost");
        assert_eq!(rig.dom.outbox[&w.request_ids[0]].status, RequestStatus::CancelRequested, "its request is asked to cancel");
    }
    let failed = rig.events("graph.failed");
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0].payload.get("reason").and_then(Value::as_str), Some("MILESTONE_BLOCKED: t:one"));
    // The failure's cause chain: the block record precedes it.
    let blocked_ids: Vec<&String> = rig.dom.journal.iter().filter(|e| e.event_type == "graph.milestone_blocked").map(|e| &e.event_id).collect();
    assert!(failed.iter().all(|f| f.cause_event_refs.iter().any(|c| blocked_ids.contains(&c))), "{failed:?}");
    // A failed instance is terminal: nothing more is selected in it.
    let before = rig.dom.instances[&rig.insts[0]].occurrences.len();
    rig.tick(&[("go:late", t())]);
    assert_eq!(rig.dom.instances[&rig.insts[0]].occurrences.len(), before);
    assert!(rig.dom.submit_input("cmd:susp", "core:suspend_instance", None, Value::map([("instance_id", rig.insts[0].as_str().into())])).is_err(), "a failed instance cannot be suspended");
    assert!(rig.dom.submit_input("cmd:cancel", "core:cancel_instance", None, Value::map([("instance_id", rig.insts[0].as_str().into())])).is_err(), "nor cancelled: it has ended");
    // And it is failed after a save and a restore, with what recorded it.
    let back = rig.restored();
    assert_eq!(back.instances[&rig.insts[1]].status, InstanceStatus::Failed);
    assert_eq!(back.journal.iter().filter(|e| e.event_type == "graph.failed").count(), 2);
    assert!(back.instances[&rig.insts[1]].blocked_milestones.contains("t:one"));
}

#[test]
fn the_resolution_scope_decides_whose_outcomes_a_group_counts() {
    // Two arcs, a member in each; one outcome each is needed: instance scope counts both together, arc scope each alone.
    let nodes = format!("[{}, {}]", step("a", r#", "arc_id": "t:x""#), step("b", r#", "arc_id": "t:y""#));
    let build = |scope: &str| {
        let extra = format!(r#", "arcs": ["t:x", "t:y"], "outcome_groups": [{}]"#, group("one_each", 1, 1, &[("a", "yes"), ("b", "yes")], &format!(r#", "resolution_scope": "{scope}""#)));
        pack_with(&nodes, &extra).unwrap()
    };
    let mut inst = Rig::new(build("instance"), 1);
    inst.tick(&[("go:a", t()), ("ans:a", "yes".into())]);
    assert_eq!(inst.status(0), InstanceStatus::Resolved, "one outcome in the instance is within 1..=1");
    let mut arc = Rig::new(build("arc"), 1);
    arc.tick(&[("go:a", t()), ("ans:a", "yes".into())]);
    assert_eq!(arc.status(0), InstanceStatus::Running, "arc t:y has none yet");
    arc.tick(&[("go:b", t()), ("ans:b", "yes".into())]);
    assert_eq!(arc.status(0), InstanceStatus::Resolved, "one in each arc");
    // With both together, instance scope is over its maximum: it would be blocked when both end.
    let mut both = Rig::new(pack_with(&nodes, &format!(r#", "completion_condition": {{"op": "lit", "value": "false"}}, "arcs": ["t:x", "t:y"], "outcome_groups": [{}]"#, group("one_each", 1, 1, &[("a", "yes"), ("b", "yes")], r#", "resolution_scope": "instance""#))).unwrap(), 1);
    both.tick(&[("go:a", t()), ("go:b", t()), ("ans:a", "yes".into()), ("ans:b", "yes".into())]);
    assert_eq!(both.events("graph.milestone_blocked").len(), 1);
    // Arc scope is blocked arc by arc, and says which.
    let mut blocked = Rig::new(build("arc"), 1);
    blocked.tick(&[("go:a", t()), ("ans:a", "no".into())]);
    let ev = blocked.events("graph.milestone_blocked");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].payload.get("arc_id").and_then(Value::as_str), Some("t:x"), "a is the only member of arc t:x and it ended with no");
    assert_eq!(blocked.status(0), InstanceStatus::Running);
}

#[test]
fn a_graph_scoped_group_counts_the_outcomes_of_every_instance_of_the_graph() {
    let nodes = format!("[{}]", step("a", ""));
    let extra = format!(r#", "outcome_groups": [{}]"#, group("quorum", 2, 2, &[("a", "yes")], r#", "resolution_scope": "graph""#));
    let mut rig = Rig::new(pack_with(&nodes, &extra).unwrap(), 3);
    // Only one instance's a can run at a time here: give a to the first by setting the fact, then stop it.
    rig.tick(&[("go:a", t()), ("ans:a", "yes".into())]);
    // a ran in all three instances at once: three outcomes in the graph, over the maximum of 2.
    assert_eq!(rig.events("graph.milestone_blocked").len(), 3, "each instance sees 3 > 2 and is blocked");
    assert!((0..3).all(|i| rig.status(i) == InstanceStatus::Running));
    // One at a time: two instances where only the first can run first.
    let mut rig = Rig::new(pack_with(&nodes, &extra).unwrap(), 2);
    rig.dom.submit_input("cmd:hold", "core:suspend_instance", None, Value::map([("instance_id", rig.insts[1].as_str().into())])).unwrap();
    rig.tick(&[("go:a", t()), ("ans:a", "yes".into())]);
    assert_eq!((rig.status(0), rig.status(1)), (InstanceStatus::Running, InstanceStatus::Suspended), "one outcome in the graph of the two it needs");
    rig.dom.submit_input("cmd:go", "core:resume_instance", None, Value::map([("instance_id", rig.insts[1].as_str().into())])).unwrap();
    rig.tick(&[]);
    assert_eq!((rig.status(0), rig.status(1)), (InstanceStatus::Resolved, InstanceStatus::Resolved), "the second instance's outcome completes the quorum for both");
}
