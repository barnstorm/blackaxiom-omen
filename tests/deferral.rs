//! OM-02.T2, OM-02.T3; spec 15.2 step 8: "Record deferred candidates and the exact reason for deferral."
//! `EpochResult::deferred` lists every node of every running instance that the epoch left unselected, with the
//! reason it was left for, on the index and on the full scan alike. `work_limit_reached` says that a candidate
//! which could have been selected was left for want of budget (spec 19.2: "When a limit is reached, return
//! `WORK_LIMIT_REACHED` and preserve pending work").

use nexus::Value;
use omen::{
    CondExpr, ConstraintDef, ContentPack, DomainConfig, EdgeDef, EdgeKind, EpochResult, GraphDef, NarrativeEffect, NodeDef, NodeKind, OmenDomain, OutcomeDef,
    ReferenceNarrativeWorld, RoleDef, RoleMode, TriBool,
};
use std::collections::BTreeMap;

/// The reference world as a world that keeps no entity types and declares so (`EntityTypeAnswer::NotAnswered`; spec
/// 20, rule 1): a role binds whoever the context names, so a role can be filled by someone the world does not know,
/// whose availability it cannot say. A world that answers for types refuses such an entity at binding instead
/// (`tests/graph_triggers.rs`).
struct Untyped<'a>(&'a ReferenceNarrativeWorld);

impl omen::WorldView for Untyped<'_> {
    fn world_id(&self) -> &str { self.0.world_id() }
    fn tick(&self) -> nexus::Tick { self.0.tick() }
    fn revision(&self) -> u64 { self.0.revision() }
    fn cursor(&self) -> u64 { self.0.cursor() }
    fn capabilities(&self) -> std::collections::BTreeSet<String> { self.0.capabilities() }
    fn entity_available(&self, entity_id: &str) -> Option<bool> { self.0.entity_available(entity_id) }
    fn entity_attr(&self, entity_id: &str, key: &str) -> Option<Value> { self.0.entity_attr(entity_id, key) }
    fn entities_of_type(&self, entity_type: &str) -> Vec<String> { self.0.entities_of_type(entity_type) }
    fn entity_type_answer(&self, _entity_id: &str, _entity_type: &str) -> omen::EntityTypeAnswer { omen::EntityTypeAnswer::NotAnswered }
    fn relationship(&self, src: &str, dst: &str, dimension: &str) -> Option<i64> { self.0.relationship(src, dst, dimension) }
    fn observer_knows(&self, observer_id: &str, fact_id: &str) -> Option<bool> { self.0.observer_knows(observer_id, fact_id) }
    fn fact(&self, key: &str) -> Option<Value> { self.0.fact(key) }
    fn events_since(&self, after_cursor: u64) -> Vec<nexus::Event> { self.0.events_since(after_cursor) }
}

fn node(id: &str, kind: NodeKind, eligibility: CondExpr) -> NodeDef {
    let mut n = NodeDef::new(id, "arc", kind);
    n.eligibility = eligibility;
    n.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    n
}

fn host_task(id: &str, eligibility: CondExpr) -> NodeDef {
    let mut n = node(id, NodeKind::HostTask, eligibility);
    n.start_effects = vec![NarrativeEffect::RequestHostTask { task_type: "example:task".into(), parameters: Value::map([]) }];
    n.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    n
}

/// One node for each reason a candidate can be left for.
fn every_reason() -> GraphDef {
    let mut g = GraphDef::new("example:reasons", 1);
    let mut subject = RoleDef::dynamic("example:subject", "person");
    subject.mode = RoleMode::Context("subject".into());
    subject.require_available = false;
    g.add_role(subject);
    g.add_role(RoleDef::dynamic("example:ghost", "ghost"));

    // Selected in the first epoch, and its repeat limit is one.
    let mut done = node("example:done", NodeKind::Observe, CondExpr::Lit(TriBool::True));
    done.priority = 50;
    g.add_node(done);
    // Requires an outcome of a node that never has one.
    g.add_node(node("example:after", NodeKind::Observe, CondExpr::Lit(TriBool::True)));
    g.add_edge(EdgeDef { id: "example:needs".into(), source_node: "example:not_yet".into(), target_node: "example:after".into(), source_outcome: Some("ok".into()), kind: EdgeKind::Requires, instance_scope: omen::EdgeScope::Instance, correlation: None, token: None, urgency_delta: 0, obligation_status: None });
    // A role nobody in the world can fill.
    let mut nobody = node("example:nobody", NodeKind::Observe, CondExpr::Lit(TriBool::True));
    nobody.roles = vec!["example:ghost".into()];
    g.add_node(nobody);
    // A condition that is false, and one the world cannot answer.
    g.add_node(node("example:not_yet", NodeKind::Observe, CondExpr::EventOccurred { event_type: "example:never".into() }));
    let mut unknown = node("example:unknown", NodeKind::Observe, CondExpr::EntityAvailable { role: "example:subject".into() });
    unknown.roles = vec!["example:subject".into()];
    g.add_node(unknown);
    // A hard constraint, with the reason code its author gave it.
    g.add_node(node("example:forbidden", NodeKind::Observe, CondExpr::Lit(TriBool::True)));
    g.add_constraint(ConstraintDef { id: "example:curfew".into(), target_node: Some("example:forbidden".into()), condition: CondExpr::Lit(TriBool::True), hard: true, soft_penalty: 0, reason_code: "CURFEW".into(), ..ConstraintDef::default() });
    // One stage for every instance: a host task holds it until the host answers.
    let mut stage = host_task("example:stage", CondExpr::Lit(TriBool::True));
    stage.exclusion_keys = vec!["example:stage".into()];
    stage.priority = 40;
    g.add_node(stage);
    // Eligible, and ranked last.
    let mut late = node("example:late", NodeKind::Observe, CondExpr::Lit(TriBool::True));
    late.priority = -5;
    g.add_node(late);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    g
}

/// A chain: the second node is eligible once the first has its outcome.
fn chain() -> GraphDef {
    let mut g = GraphDef::new("example:chain", 1);
    g.add_node(node("example:first", NodeKind::Observe, CondExpr::Lit(TriBool::True)));
    g.add_node(node("example:second", NodeKind::Observe, CondExpr::NodeOutcomeIs { node_id: "example:first".into(), outcome_id: "ok".into() }));
    g.completion_condition = CondExpr::NodeOutcomeIs { node_id: "example:second".into(), outcome_id: "ok".into() };
    g
}

fn domain(indexed: bool, world: &ReferenceNarrativeWorld) -> OmenDomain {
    let mut pack = ContentPack::new("example:deferral", "1");
    pack.add_graph(every_reason());
    pack.add_graph(chain());
    let mut cfg = DomainConfig::new("dom:deferral", "world:deferral", 1);
    cfg.indexed_routing = indexed;
    OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap()
}

fn start(dom: &mut OmenDomain, graph: &str, subject: &str, command: &str) -> String {
    dom.instantiate_graph(graph, BTreeMap::from([("subject".to_string(), Value::from(subject))]), command).unwrap()
}

fn reasons(r: &EpochResult, instance: &str) -> Vec<(String, String)> {
    r.deferred.iter().filter(|(i, _, _)| i == instance).map(|(_, n, why)| (n.clone(), why.clone())).collect()
}

fn list(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(n, why)| (n.to_string(), why.to_string())).collect()
}

const GHOST: &str = "BINDING_UNAVAILABLE: role example:ghost left unfilled: insufficient candidates";

fn every_unselected_candidate_is_listed(indexed: bool) {
    let mut world = ReferenceNarrativeWorld::new("world:deferral");
    world.add_entity("person:a", "person", true);
    let mut dom = domain(indexed, &world);
    // a and b are about someone the world does not know: whether they are available is unknown. The world keeps no
    // entity types, so the role takes them.
    let a = start(&mut dom, "example:reasons", "person:stranger", "start:a");
    let b = start(&mut dom, "example:reasons", "person:stranger", "start:b");

    // Epoch 1, budget 3: a's `done`, b's `done`, then the stage, which a takes (the same score; a is first in
    // instance order). The budget is spent with a's and b's `late` still eligible.
    world.advance_tick(1);
    let r = dom.process_epoch(&Untyped(&world), 3).unwrap();
    assert_eq!(r.occurrences_selected, 3);
    assert!(r.work_limit_reached, "eligible candidates were left for want of budget");
    let common = [
        ("example:after", "DEPENDENCY_BLOCKED"),
        ("example:done", "REPEAT_EXHAUSTED"),
        ("example:forbidden", "CURFEW"),
        ("example:late", "WORK_LIMIT_REACHED"),
        ("example:nobody", GHOST),
        ("example:not_yet", "ELIGIBILITY_FALSE"),
    ];
    let with = |more: &[(&str, &str)]| {
        let mut all = list(&common);
        all.extend(list(more));
        all.sort();
        all
    };
    // a holds the stage with an active host task: one occurrence at a time is its repeat limit. b finds it held.
    assert_eq!(reasons(&r, &a), with(&[("example:stage", "REPEAT_EXHAUSTED"), ("example:unknown", "ELIGIBILITY_UNKNOWN")]), "epoch 1, instance a");
    assert_eq!(reasons(&r, &b), with(&[("example:stage", "EXCLUSION_RESERVED"), ("example:unknown", "ELIGIBILITY_UNKNOWN")]), "epoch 1, instance b");
    assert_eq!(r.deferred.len(), 16, "every node of both instances, and nothing else");

    // Epoch 2, budget 1: a's `late` is selected; b's is left for the budget again.
    world.advance_tick(1);
    let r = dom.process_epoch(&Untyped(&world), 1).unwrap();
    assert_eq!(r.occurrences_selected, 1);
    assert!(r.work_limit_reached);
    assert_eq!(reasons(&r, &a).iter().find(|(n, _)| n == "example:late").unwrap().1, "REPEAT_EXHAUSTED");
    assert_eq!(reasons(&r, &b).iter().find(|(n, _)| n == "example:late").unwrap().1, "WORK_LIMIT_REACHED");

    // Epoch 3, budget 1: b's `late` is selected and the budget is spent exactly. Nothing that could be selected
    // is left, so no limit was reached.
    world.advance_tick(1);
    let r = dom.process_epoch(&Untyped(&world), 1).unwrap();
    assert_eq!(r.occurrences_selected, 1);
    assert!(!r.work_limit_reached, "the budget was spent and nothing eligible was left: {:?}", r.deferred);
    assert_eq!(reasons(&r, &b).iter().find(|(n, _)| n == "example:late").unwrap().1, "REPEAT_EXHAUSTED");
    assert_eq!(reasons(&r, &b).iter().find(|(n, _)| n == "example:stage").unwrap().1, "EXCLUSION_RESERVED", "still held by a");

    // A budget of nothing: nothing is selected, and the reasons are those of this frontier, not of the last
    // epoch that evaluated. The world now has the person and a ghost.
    world.advance_tick(1);
    world.add_entity("person:stranger", "person", false);
    world.add_entity("ghost:1", "ghost", true);
    let r = dom.process_epoch(&Untyped(&world), 0).unwrap();
    assert_eq!(r.occurrences_selected, 0);
    assert!(r.work_limit_reached, "`nobody` can be selected now and the budget is nothing");
    for instance in [&a, &b] {
        let now = reasons(&r, instance);
        assert_eq!(now.iter().find(|(n, _)| n == "example:nobody").unwrap().1, "WORK_LIMIT_REACHED");
        assert_eq!(now.iter().find(|(n, _)| n == "example:unknown").unwrap().1, "ELIGIBILITY_FALSE", "the world knows the person now, and they are not available");
    }

    // A suspended instance has no candidates: it is not listed. An instance that has ended is not either.
    dom.submit_input("suspend:b", "core:suspend_instance", None, Value::map([("instance_id", b.as_str().into())])).unwrap();
    let c = start(&mut dom, "example:chain", "person:a", "start:c");
    world.advance_tick(1);
    let r = dom.process_epoch(&Untyped(&world), 8).unwrap();
    assert_eq!(r.occurrences_selected, 3, "a's `nobody`, and the chain's two nodes");
    assert!(!r.work_limit_reached);
    assert!(reasons(&r, &b).is_empty(), "b is suspended");
    assert!(reasons(&r, &c).is_empty(), "the chain is complete");
    assert_eq!(reasons(&r, &a).len(), 8);
    dom.submit_input("resume:b", "core:resume_instance", None, Value::map([("instance_id", b.as_str().into())])).unwrap();
    world.advance_tick(1);
    let r = dom.process_epoch(&Untyped(&world), 8).unwrap();
    assert_eq!(r.occurrences_selected, 1, "b's `nobody`");
    assert_eq!(reasons(&r, &b).len(), 8, "b runs again and is listed again");
}

#[test]
fn every_unselected_candidate_is_deferred_with_its_exact_reason_on_the_index() {
    every_unselected_candidate_is_listed(true);
}

#[test]
fn every_unselected_candidate_is_deferred_with_its_exact_reason_on_the_full_scan() {
    every_unselected_candidate_is_listed(false);
}

/// The last selection an epoch's budget allows can make another node eligible. That node was never ranked, and
/// its reason is still the truth of this frontier: it is eligible and the budget is spent.
#[test]
fn a_node_the_last_selection_made_eligible_is_deferred_for_the_budget_and_selected_next() {
    for indexed in [true, false] {
        let mut world = ReferenceNarrativeWorld::new("world:deferral");
        let mut dom = domain(indexed, &world);
        let c = start(&mut dom, "example:chain", "person:a", "start:c");
        world.advance_tick(1);
        let r = dom.process_epoch(&Untyped(&world), 1).unwrap();
        assert_eq!(r.occurrences_selected, 1);
        assert_eq!(reasons(&r, &c), list(&[("example:first", "REPEAT_EXHAUSTED"), ("example:second", "WORK_LIMIT_REACHED")]), "indexed: {indexed}");
        assert!(r.work_limit_reached, "indexed: {indexed}");
        world.advance_tick(1);
        let r = dom.process_epoch(&Untyped(&world), 1).unwrap();
        assert_eq!(r.occurrences_selected, 1, "the pending work was preserved");
        assert!(!r.work_limit_reached, "indexed: {indexed}");
        assert!(dom.instances[&c].occurrences.values().any(|o| o.node_id == "example:second"));
    }
}

/// Spec 24.1: the candidate explanation distinguishes `eligible`, `blocked`, `unknown`, `deferred`, `exhausted` and
/// `unavailable`. Each is the status of the reason the epoch gives for the same node at the same frontier.
#[test]
fn the_candidate_explanation_gives_each_reason_its_status_and_names_the_owner_of_a_held_key() {
    use omen::CandidateStatus::*;
    let mut world = ReferenceNarrativeWorld::new("world:deferral");
    world.add_entity("person:a", "person", true);
    let mut dom = domain(true, &world);
    let a = start(&mut dom, "example:reasons", "person:stranger", "start:a");
    let b = start(&mut dom, "example:reasons", "person:stranger", "start:b");
    world.advance_tick(1);
    let r = dom.process_epoch(&Untyped(&world), 3).unwrap();
    let holder = dom.instances[&a].occurrences.values().find(|o| o.node_id == "example:stage").unwrap().occurrence_id.clone();

    let expected = [
        ("example:after", Blocked, "DEPENDENCY_BLOCKED", "DEPENDENCY_BLOCKED"),
        ("example:done", Exhausted, "repeat limit or cooldown", "REPEAT_EXHAUSTED"),
        ("example:forbidden", Blocked, "CURFEW", "CURFEW"),
        ("example:late", Eligible, "evaluated", "WORK_LIMIT_REACHED"),
        ("example:nobody", Unavailable, "role example:ghost left unfilled: insufficient candidates", GHOST),
        ("example:not_yet", Blocked, "evaluated", "ELIGIBILITY_FALSE"),
        ("example:stage", Deferred, "EXCLUSION_RESERVED", "EXCLUSION_RESERVED"),
        ("example:unknown", Unknown, "evaluated", "ELIGIBILITY_UNKNOWN"),
    ];
    let deferred = reasons(&r, &b);
    assert_eq!(deferred.len(), expected.len());
    let before = dom.state_hash();
    for (node, status, reason, deferred_as) in expected {
        let explained = dom.explain_candidate(&b, node, &Untyped(&world)).unwrap();
        assert_eq!((explained.status, explained.reason.as_str()), (status, reason), "{node}");
        assert!(deferred.contains(&(node.to_string(), deferred_as.to_string())), "{node}: the epoch's reason");
        let owners = if node == "example:stage" { vec![("example:stage".to_string(), holder.clone())] } else { vec![] };
        assert_eq!(explained.exclusion_owners, owners, "{node}");
    }
    assert_eq!(dom.state_hash(), before, "explaining changes nothing");
    // The eligibility leaves are there for a node whose eligibility was read.
    let not_yet = dom.explain_candidate(&b, "example:not_yet", &Untyped(&world)).unwrap();
    assert_eq!((not_yet.eval.value, not_yet.eval.leaves.len()), (TriBool::False, 1));
}
