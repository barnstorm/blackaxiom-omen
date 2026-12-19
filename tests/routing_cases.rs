//! OM-03.T3, case by case: every kind of change that can make a candidate stale, alone, with nothing else going on
//! to hide a miss (spec 9.3: "Index predicates by dependencies. On a committed event, mark affected expressions
//! dirty. ... Perform a full invalidation when a provider cannot supply reliable dependency information."; AT-06:
//! "Indexed and full evaluations give identical results.").
//!
//! Each case drives two domains, one on the index and one on the reference full scan, through the same ticks and
//! asks after every epoch for the same result, the same journal and the same state hash; and it says which nodes
//! the epoch must select. `tests/routing_perf.rs` does the same on a randomized stream, where a busy world can
//! re-evaluate a candidate for a reason other than the one that mattered.

use nexus::Value;
use omen::{
    CondExpr, ConstraintDef, ContentPack, DeadlineDisposition, DomainConfig, EventScope, GraphDef, InstanceStatus, NarrativeEffect, NodeDef, NodeKind, ObligationDef,
    ObligationStatus, OmenDomain, OutcomeDef, ReferenceNarrativeWorld, RepeatPolicy, RepeatScope, RoleDef, RoleMode, TriBool,
};
use std::collections::BTreeMap;

const INDEXED: usize = 0;
const FULL: usize = 1;

/// Two domains over one world: `doms[INDEXED]` on the index, `doms[FULL]` on the full scan.
struct Pair {
    world: ReferenceNarrativeWorld,
    doms: Vec<OmenDomain>,
    command: u64,
    read: usize,
}

impl Pair {
    fn new(graphs: Vec<GraphDef>) -> Self {
        let mut world = ReferenceNarrativeWorld::new("world:cases");
        world.add_entity("person:a", "person", true);
        world.add_entity("person:b", "person", true);
        let doms = [true, false]
            .iter()
            .map(|indexed| {
                let mut pack = ContentPack::new("example:cases", "1");
                for g in &graphs {
                    pack.add_graph(g.clone());
                }
                let mut cfg = DomainConfig::new("dom:cases", "world:cases", 1);
                cfg.indexed_routing = *indexed;
                OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap()
            })
            .collect();
        Pair { world, doms, command: 0, read: 0 }
    }

    fn next_command(&mut self) -> String {
        self.command += 1;
        format!("cmd:{}", self.command)
    }

    /// Starts an instance of `graph` about `subject` in both domains.
    fn start(&mut self, graph: &str, subject: &str) -> String {
        let command = self.next_command();
        let ids: Vec<String> = self.doms.iter_mut().map(|d| d.instantiate_graph(graph, BTreeMap::from([("subject".into(), Value::from(subject))]), &command).unwrap()).collect();
        assert_eq!(ids[INDEXED], ids[FULL]);
        ids[FULL].clone()
    }

    /// The same host input to both domains; both accept it.
    fn input(&mut self, input_type: &str, payload: Value) {
        let command = self.next_command();
        for d in &mut self.doms {
            d.submit_input(&command, input_type, None, payload.clone()).unwrap_or_else(|e| panic!("{input_type}: {}", e.message));
        }
    }

    /// The one request the domains are waiting on.
    fn pending_request(&self) -> String {
        let pending = self.doms[FULL].read_pending_requests(None);
        assert_eq!(pending, self.doms[INDEXED].read_pending_requests(None));
        assert_eq!(pending.len(), 1, "one request is open");
        pending[0].request_id.clone()
    }

    /// The next tick and one epoch in both domains under `budget`: the same result, journal and state hash. Returns
    /// what the epoch selected, in order, as `(instance, node)`.
    fn tick_under(&mut self, budget: usize) -> Vec<(String, String)> {
        self.world.advance_tick(1);
        let world = &self.world;
        let results: Vec<_> = self.doms.iter_mut().map(|d| d.process_epoch(world, budget).unwrap()).collect();
        let tick = self.world.tick;
        assert_eq!(results[INDEXED], results[FULL], "tick {tick}: the index and the full scan return the same epoch result");
        assert_eq!(self.doms[INDEXED].journal, self.doms[FULL].journal, "tick {tick}: the same journal");
        assert_eq!(self.doms[INDEXED].state_hash(), self.doms[FULL].state_hash(), "tick {tick}: the same state hash");
        let selected: Vec<(String, String)> =
            self.doms[FULL].journal[self.read..].iter().filter(|e| e.event_type == "node.selected").map(|e| (e.instance_id.clone(), e.node_id.clone().unwrap())).collect();
        self.read = self.doms[FULL].journal.len();
        selected
    }

    /// The next tick and one epoch: the nodes it selected.
    fn tick(&mut self) -> Vec<String> {
        self.tick_under(64).into_iter().map(|(_, node)| node).collect()
    }

    fn status(&self, instance: &str) -> InstanceStatus {
        assert_eq!(self.doms[INDEXED].instances[instance].status, self.doms[FULL].instances[instance].status);
        self.doms[FULL].instances[instance].status
    }

    /// How many node candidates the index evaluated in the last epoch.
    fn indexed_evaluations(&self) -> usize {
        self.doms[INDEXED].last_epoch_work().nodes_evaluated
    }
}

fn ok() -> OutcomeDef {
    OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }
}

fn node(id: &str, kind: NodeKind, eligibility: CondExpr) -> NodeDef {
    let mut n = NodeDef::new(id, "arc", kind);
    n.eligibility = eligibility;
    n.outcomes = vec![ok()];
    n
}

/// A node that asks the host for a task and resolves `ok` when the host completes it.
fn host_task(id: &str, eligibility: CondExpr) -> NodeDef {
    let mut n = node(id, NodeKind::HostTask, eligibility);
    n.start_effects = vec![NarrativeEffect::RequestHostTask { task_type: "example:task".into(), parameters: Value::map([]) }];
    n.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    n
}

fn graph(id: &str, nodes: Vec<NodeDef>) -> GraphDef {
    let mut g = GraphDef::new(id, 1);
    for n in nodes {
        g.add_node(n);
    }
    g.completion_condition = CondExpr::Lit(TriBool::False);
    g
}

/// A role bound to the instance's subject, that nothing rebinds and that asks nothing of the world.
fn subject_role(id: &str) -> RoleDef {
    let mut r = RoleDef::dynamic(id, "person");
    r.mode = RoleMode::Context("subject".into());
    r.require_available = false;
    r.replacement_allowed = false;
    r
}

fn occurred(event_type: &str) -> CondExpr {
    CondExpr::EventOccurred { event_type: event_type.into() }
}

fn fact(key: &str) -> CondExpr {
    CondExpr::WorldFactEquals { key: key.into(), value: Value::Bool(true) }
}

fn names(nodes: &[&str]) -> Vec<String> {
    nodes.iter().map(|n| n.to_string()).collect()
}

// ------------------------------------------------------------------------------------- what the clock alone changes

#[test]
fn a_cooldown_that_runs_out_makes_its_node_a_candidate_again_with_no_event() {
    let mut again = node("example:again", NodeKind::Observe, CondExpr::Lit(TriBool::True));
    again.repeat = RepeatPolicy { scope: RepeatScope::Instance, max_count: 3, cooldown_ticks: 3, count_on_select: true };
    let mut p = Pair::new(vec![graph("example:g", vec![again])]);
    p.start("example:g", "person:a");
    let selected_at: Vec<u64> = (1..=8).filter(|_| !p.tick().is_empty()).collect();
    assert_eq!(selected_at, vec![1, 4, 7], "selected, then again each time three ticks have passed, and no more than three times");
}

// ------------------------------------------------------------------------------------- what the world alone changes

#[test]
fn a_role_whose_entity_becomes_available_makes_its_node_a_candidate_with_no_event() {
    let mut g = graph("example:g", vec![]);
    let mut by_context = subject_role("example:by_context");
    by_context.require_available = true;
    g.add_role(by_context);
    let mut by_name = subject_role("example:by_name");
    by_name.mode = RoleMode::Fixed("person:b".into());
    by_name.require_available = true;
    g.add_role(by_name);
    for (id, role) in [("example:context_role", "example:by_context"), ("example:fixed_role", "example:by_name")] {
        let mut n = node(id, NodeKind::Observe, CondExpr::Lit(TriBool::True));
        n.roles = vec![role.into()];
        g.add_node(n);
    }
    let mut p = Pair::new(vec![g]);
    p.world.set_available("person:a", false);
    p.world.set_available("person:b", false);
    p.start("example:g", "person:a");
    assert_eq!(p.tick(), names(&[]), "neither entity is available");
    assert_eq!(p.tick(), names(&[]));
    p.world.set_available("person:a", true);
    assert_eq!(p.tick(), names(&["example:context_role"]), "the context role's entity is available now");
    assert_eq!(p.tick(), names(&[]));
    p.world.set_available("person:b", true);
    assert_eq!(p.tick(), names(&["example:fixed_role"]), "the fixed role's entity is available now");
}

#[test]
fn an_entity_the_world_adds_fills_a_role_that_is_a_choice_with_no_event() {
    let mut g = graph("example:g", vec![]);
    let mut guard = RoleDef::dynamic("example:guard", "guard");
    guard.require_available = false;
    g.add_role(guard);
    let mut crowd = RoleDef::dynamic("example:crowd", "onlooker");
    crowd.mode = RoleMode::Collective;
    crowd.require_available = false;
    crowd.min_cardinality = 2;
    crowd.max_cardinality = 2;
    g.add_role(crowd);
    let mut confidant = RoleDef::dynamic("example:confidant", "person");
    confidant.require_available = false;
    confidant.required_fact = Some("example:the_secret".into());
    g.add_role(confidant);
    for (id, role) in [("example:guarded", "example:guard"), ("example:watched", "example:crowd"), ("example:confided", "example:confidant")] {
        let mut n = node(id, NodeKind::Observe, CondExpr::Lit(TriBool::True));
        n.roles = vec![role.into()];
        g.add_node(n);
    }
    let mut p = Pair::new(vec![g]);
    p.start("example:g", "person:a");
    assert_eq!(p.tick(), names(&[]), "no guard, no crowd, nobody knows the secret");
    p.world.add_entity("guard:1", "guard", true);
    assert_eq!(p.tick(), names(&["example:guarded"]), "a dynamic role: the world has a guard now");
    p.world.add_entity("onlooker:1", "onlooker", true);
    assert_eq!(p.tick(), names(&[]), "one onlooker is not a crowd of two");
    p.world.add_entity("onlooker:2", "onlooker", true);
    assert_eq!(p.tick(), names(&["example:watched"]), "a collective role: the world has two onlookers now");
    p.world.set_belief("person:b", "example:the_secret", true);
    assert_eq!(p.tick(), names(&["example:confided"]), "a role that asks for a fact: someone knows it now");
    assert_eq!(p.doms[FULL].instances.values().next().unwrap().bindings["example:confidant"].entities, vec!["person:b".to_string()]);
}

#[test]
fn each_world_and_clock_predicate_is_read_again_when_the_world_or_the_clock_changes_with_no_event() {
    let mut g = graph("example:g", vec![]);
    g.add_role(subject_role("example:subject"));
    let mut other = subject_role("example:other");
    other.mode = RoleMode::Fixed("person:b".into());
    g.add_role(other);
    let subject = || "example:subject".to_string();
    let conditions = [
        ("example:available", CondExpr::EntityAvailable { role: subject() }),
        ("example:attribute", CondExpr::EntityAttrEquals { role: subject(), key: "mood".into(), value: Value::from("grim") }),
        ("example:relationship", CondExpr::RelationshipAtLeast { source_role: subject(), target_role: "example:other".into(), dimension: "trust".into(), min_value: 5 }),
        ("example:knowledge", CondExpr::ObserverKnows { observer_role: subject(), fact_id: "example:the_secret".into() }),
        ("example:fact", fact("example:flag")),
        ("example:clock", CondExpr::TickAtLeast(12)),
        ("example:window", CondExpr::All(vec![occurred("example:alarm"), CondExpr::Not(Box::new(CondExpr::EventWithin { event_type: "example:alarm".into(), ticks: 1 }))])),
    ];
    for (id, condition) in conditions {
        let mut n = node(id, NodeKind::Observe, condition);
        n.roles = vec!["example:subject".into(), "example:other".into()];
        g.add_node(n);
    }
    let mut p = Pair::new(vec![g]);
    p.world.set_available("person:a", false);
    p.start("example:g", "person:a");
    assert_eq!(p.tick(), names(&[]), "tick 1: nothing holds yet");

    p.world.set_available("person:a", true);
    assert_eq!(p.tick(), names(&["example:available"]), "tick 2: entity_available");
    p.world.set_attr("person:a", "mood", Value::from("grim"));
    assert_eq!(p.tick(), names(&["example:attribute"]), "tick 3: entity_attr_equals");
    p.world.set_relationship("person:a", "person:b", "trust", 5);
    assert_eq!(p.tick(), names(&["example:relationship"]), "tick 4: relationship_at_least");
    p.world.set_belief("person:a", "example:the_secret", true);
    assert_eq!(p.tick(), names(&["example:knowledge"]), "tick 5: observer_knows");
    p.world.set_fact("example:flag", Value::Bool(true));
    assert_eq!(p.tick(), names(&["example:fact"]), "tick 6: world_fact_equals");

    // The window: an alarm at tick 7 is within one tick at ticks 7 and 8, and no longer at tick 9. Nothing arrives
    // at tick 9 but the tick.
    p.world.advance_tick(1);
    p.world.emit_event("example:alarm", Value::map([]));
    let world = &p.world;
    for d in &mut p.doms {
        assert_eq!(d.process_epoch(world, 64).unwrap().occurrences_selected, 0, "tick 7: the alarm has just sounded");
    }
    p.read = p.doms[FULL].journal.len();
    assert_eq!(p.tick(), names(&[]), "tick 8: still within a tick of the alarm");
    assert_eq!(p.tick(), names(&["example:window"]), "tick 9: event_within no longer holds");
    assert_eq!(p.tick(), names(&[]), "tick 10");
    assert_eq!(p.tick(), names(&[]), "tick 11");
    assert_eq!(p.tick(), names(&["example:clock"]), "tick 12: tick_at_least");
}

#[test]
fn a_world_condition_in_a_constraint_or_in_the_completion_is_read_again_with_no_event() {
    let acts = || vec![node("example:walk", NodeKind::Observe, CondExpr::Lit(TriBool::True)), node("example:talk", NodeKind::Observe, CondExpr::Lit(TriBool::True))];
    // One graph with a hard constraint on one node and a completion the world and the clock decide; another with a
    // hard constraint on the whole graph. Apart, so that neither makes the other's nodes be read again.
    let mut curfew = graph("example:curfew", acts());
    curfew.add_constraint(ConstraintDef { id: "example:curfew".into(), target_node: Some("example:walk".into()), condition: fact("example:curfew"), hard: true, soft_penalty: 0, reason_code: "CURFEW".into(), ..ConstraintDef::default() });
    curfew.completion_condition = CondExpr::All(vec![fact("example:over"), CondExpr::TickAtLeast(7)]);
    let mut siege = graph("example:siege", acts());
    siege.add_constraint(ConstraintDef { id: "example:siege".into(), target_node: None, condition: fact("example:siege"), hard: true, soft_penalty: 0, reason_code: "SIEGE".into(), ..ConstraintDef::default() });
    let mut p = Pair::new(vec![curfew, siege]);
    p.world.set_fact("example:curfew", Value::Bool(true));
    p.world.set_fact("example:siege", Value::Bool(true));
    let (under_curfew, under_siege) = (p.start("example:curfew", "person:a"), p.start("example:siege", "person:b"));
    let select = |instance: &String, node: &str| (instance.clone(), node.to_string());
    assert_eq!(p.tick_under(64), vec![select(&under_curfew, "example:talk")], "tick 1: the curfew forbids the walk, the siege forbids every node");
    assert_eq!(p.tick(), names(&[]), "tick 2");
    p.world.set_fact("example:siege", Value::Bool(false));
    assert_eq!(p.tick_under(64), vec![select(&under_siege, "example:talk"), select(&under_siege, "example:walk")], "tick 3: the siege is lifted");
    assert_eq!(p.tick(), names(&[]), "tick 4");
    p.world.set_fact("example:curfew", Value::Bool(false));
    assert_eq!(p.tick_under(64), vec![select(&under_curfew, "example:walk")], "tick 5: the curfew is lifted");
    p.world.set_fact("example:over", Value::Bool(true));
    assert_eq!(p.tick(), names(&[]), "tick 6");
    assert_eq!(p.status(&under_curfew), InstanceStatus::Running, "tick 6: the world says it is over, the clock does not yet");
    assert_eq!(p.tick(), names(&[]), "tick 7");
    assert_eq!(p.status(&under_curfew), InstanceStatus::Resolved, "tick 7: the completion holds, and nothing but the tick arrived");
    assert_eq!(p.status(&under_siege), InstanceStatus::Running);
}

// --------------------------------------------------------------------------------------------- what an event changes

#[test]
fn an_event_reaches_the_constraints_and_the_completion_that_name_it() {
    let not_before = |event_type: &str| CondExpr::Not(Box::new(occurred(event_type)));
    let mut g = graph("example:g", vec![node("example:walk", NodeKind::Observe, CondExpr::Lit(TriBool::True)), node("example:talk", NodeKind::Observe, CondExpr::Lit(TriBool::True))]);
    g.add_constraint(ConstraintDef { id: "example:until_dawn".into(), target_node: None, condition: not_before("example:dawn"), hard: true, soft_penalty: 0, reason_code: "NIGHT".into(), ..ConstraintDef::default() });
    g.add_constraint(ConstraintDef { id: "example:until_clear".into(), target_node: Some("example:walk".into()), condition: not_before("example:all_clear"), hard: true, soft_penalty: 0, reason_code: "NOT_CLEAR".into(), ..ConstraintDef::default() });
    g.completion_condition = CondExpr::EventMatched { event_type: "example:curtain".into(), scope: EventScope::Instance, role_id: None, payload_equals: BTreeMap::new(), consume: None };
    let mut p = Pair::new(vec![g]);
    let (a, b) = (p.start("example:g", "person:a"), p.start("example:g", "person:b"));
    assert_eq!(p.tick(), names(&[]), "tick 1: night for both");
    assert_eq!(p.indexed_evaluations(), 4, "tick 1: two new instances of two nodes");
    assert_eq!(p.tick(), names(&[]), "tick 2");
    assert_eq!(p.indexed_evaluations(), 0, "tick 2: nothing arrived and nothing here reads the world: the index evaluates nothing");

    p.world.emit_event("example:dawn", Value::map([]));
    assert_eq!(p.tick_under(64), vec![(a.clone(), "example:talk".to_string()), (b.clone(), "example:talk".to_string())], "tick 3: a constraint on the whole graph is lifted for every node of every instance");
    p.world.emit_event("example:all_clear", Value::map([]));
    assert_eq!(p.tick_under(64), vec![(a.clone(), "example:walk".to_string()), (b.clone(), "example:walk".to_string())], "tick 4: a constraint on one node is lifted");

    // The completion is about the instance: the curtain for person:b ends b's and not a's.
    assert_eq!(p.tick(), names(&[]), "tick 5");
    p.world.emit_event_with("example:curtain", None, vec!["person:b".into()], Value::map([]));
    assert_eq!(p.tick(), names(&[]), "tick 6");
    assert_eq!((p.status(&a), p.status(&b)), (InstanceStatus::Running, InstanceStatus::Resolved), "tick 6: the curtain fell for b");

    // An instance that has ended is out of the index: another curtain for b is put to nobody.
    p.world.emit_event_with("example:curtain", None, vec!["person:b".into()], Value::map([]));
    assert_eq!(p.tick(), names(&[]), "tick 7");
    assert_eq!(p.doms[INDEXED].last_epoch_work().routing_checks, 0, "tick 7: the event is about an instance that has ended");
    assert_eq!(p.doms[FULL].last_epoch_work().routing_checks, 1, "tick 7: the full scan puts it to the one live instance");
    p.world.emit_event_with("example:curtain", None, vec![a.clone()], Value::map([]));
    assert_eq!(p.tick(), names(&[]), "tick 8");
    assert_eq!(p.status(&a), InstanceStatus::Resolved, "tick 8: the curtain fell for a, named by its instance id");
    // And an event every instance of the graph would have been reached by is put to nobody once all have ended.
    p.world.emit_event("example:dawn", Value::map([]));
    assert_eq!(p.tick(), names(&[]), "tick 9");
    assert_eq!((p.doms[INDEXED].last_epoch_work().routing_checks, p.doms[FULL].last_epoch_work().routing_checks), (0, 0), "tick 9: no instance is live");
}

#[test]
fn an_event_only_an_outcome_condition_names_is_kept_for_when_the_outcome_is_read() {
    // No eligibility, constraint or completion names these events: they make no candidate stale, and the instance
    // still has to have them when the host's answer makes the engine read the outcomes.
    let mut ask = host_task("example:ask", CondExpr::Lit(TriBool::True));
    let done = || CondExpr::RequestResultIs { expected: "completed".into() };
    let about_me = CondExpr::EventMatched { event_type: "example:interruption".into(), scope: EventScope::Instance, role_id: None, payload_equals: BTreeMap::new(), consume: None };
    ask.outcomes = vec![
        OutcomeDef { id: "interrupted".into(), when: CondExpr::All(vec![done(), about_me]), order: Some(1), effects: vec![] },
        OutcomeDef { id: "hurried".into(), when: CondExpr::All(vec![done(), CondExpr::EventWithin { event_type: "example:bell".into(), ticks: 5 }]), order: Some(2), effects: vec![] },
        OutcomeDef { id: "in_peace".into(), when: done(), order: Some(3), effects: vec![] },
    ];
    let mut p = Pair::new(vec![graph("example:g", vec![ask])]);
    let (a, b) = (p.start("example:g", "person:a"), p.start("example:g", "person:b"));
    assert_eq!(p.tick().len(), 2, "tick 1: a and b ask");
    // While the host works: the bell, which everyone hears, and an interruption of b.
    p.world.emit_event("example:bell", Value::map([]));
    p.world.emit_event_with("example:interruption", None, vec!["person:b".into()], Value::map([]));
    assert_eq!(p.tick(), names(&[]), "tick 2");
    assert_eq!(p.indexed_evaluations(), 0, "tick 2: the events made no candidate stale");
    // c starts after the bell and has not heard it.
    let c = p.start("example:g", "person:a");
    assert_eq!(p.tick_under(64), vec![(c.clone(), "example:ask".to_string())], "tick 3: c asks");
    let requests = p.doms[FULL].read_pending_requests(None);
    for instance in [&a, &b, &c] {
        let request = requests.iter().find(|r| r.instance_id == **instance).unwrap().request_id.clone();
        p.input("core:record_task_result", Value::map([("request_id", request.as_str().into()), ("status", "completed".into())]));
    }
    assert_eq!(p.tick(), names(&[]), "tick 4");
    let outcome_of = |instance: &String| p.doms[INDEXED].instances[instance].occurrences.values().next().unwrap().outcome_id.clone().unwrap();
    assert_eq!((outcome_of(&a).as_str(), outcome_of(&b).as_str(), outcome_of(&c).as_str()), ("hurried", "interrupted", "in_peace"));
}

// -------------------------------------------------------------------------------------- what a host input changes

#[test]
fn a_host_input_makes_the_candidates_of_its_instance_stale_with_no_event() {
    let outcome_is = |node: &str| CondExpr::NodeOutcomeIs { node_id: node.into(), outcome_id: "ok".into() };
    let mut tell = node("example:tell", NodeKind::Disclose, outcome_is("example:ask"));
    tell.start_effects = vec![NarrativeEffect::RequestDisclosure { audience_id: "example:town".into(), content_ref: "example:news".into(), parameters: Value::map([]) }];
    tell.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    let told = node("example:told", NodeKind::Observe, CondExpr::AudienceDisclosed { audience_id: "example:town".into(), content_ref: "example:news".into() });
    let mut owe = node("example:owe", NodeKind::Narrative, outcome_is("example:told"));
    owe.priority = 5;
    let free = node("example:free", NodeKind::Narrative, CondExpr::ObligationIs { obligation_def_id: "example:debt".into(), status: ObligationStatus::Waived });
    let mut g = graph("example:g", vec![host_task("example:ask", CondExpr::Lit(TriBool::True)), tell, told, owe, free]);
    g.add_obligation(ObligationDef { id: "example:debt".into(), open_on: "example:owe".into(), permitted_dispositions: vec!["forgiven".into()], deadline_ticks: 50, escalation: vec![], closure_required: true });
    g.completion_condition = CondExpr::All(vec![outcome_is("example:free"), CondExpr::AllObligationsDisposed]);
    let mut p = Pair::new(vec![g]);
    let instance = p.start("example:g", "person:a");
    assert_eq!(p.tick(), names(&["example:ask"]), "tick 1");
    assert_eq!(p.tick(), names(&[]), "tick 2: the host has not answered");
    assert_eq!(p.indexed_evaluations(), 0, "tick 2: nothing changed");

    // core:record_task_result
    let request = p.pending_request();
    p.input("core:record_task_result", Value::map([("request_id", request.as_str().into()), ("status", "completed".into())]));
    assert_eq!(p.tick(), names(&["example:tell"]), "tick 3: the task's result resolved the node the next one waits for");
    assert_eq!(p.tick(), names(&[]), "tick 4: the audience has not been told");

    // core:acknowledge_disclosure
    let request = p.pending_request();
    p.input("core:acknowledge_disclosure", Value::map([("request_id", request.as_str().into())]));
    assert_eq!(p.tick(), names(&["example:told", "example:owe"]), "tick 5: the disclosure is acknowledged; the node after it follows in the same epoch");
    assert_eq!(p.tick(), names(&[]), "tick 6: the debt is open");
    assert_eq!(p.status(&instance), InstanceStatus::Running);

    // core:dispose_obligation
    p.input("core:dispose_obligation", Value::map([("instance_id", instance.as_str().into()), ("obligation_def_id", "example:debt".into()), ("disposition", "forgiven".into()), ("status", "waived".into())]));
    assert_eq!(p.tick(), names(&["example:free"]), "tick 7: the debt is waived");
    assert_eq!(p.status(&instance), InstanceStatus::Resolved, "tick 7: and the instance, with no obligation left open, is complete");
}

#[test]
fn an_obligation_deadline_makes_the_candidates_of_its_instance_stale_with_no_event() {
    let mourn = node("example:mourn", NodeKind::Narrative, CondExpr::ObligationIs { obligation_def_id: "example:debt".into(), status: ObligationStatus::Broken });
    let mut g = graph("example:g", vec![node("example:lend", NodeKind::Narrative, CondExpr::Lit(TriBool::True)), mourn]);
    g.add_obligation(ObligationDef { id: "example:debt".into(), open_on: "example:lend".into(), permitted_dispositions: vec!["lapsed".into()], deadline_ticks: 3, escalation: vec![], closure_required: true });
    g.deadline_dispositions.insert("example:debt".into(), DeadlineDisposition { disposition: "lapsed".into(), status: ObligationStatus::Broken });
    let mut p = Pair::new(vec![g]);
    p.start("example:g", "person:a");
    assert_eq!(p.tick(), names(&["example:lend"]), "tick 1");
    assert_eq!(p.tick(), names(&[]), "tick 2");
    assert_eq!(p.tick(), names(&[]), "tick 3");
    assert_eq!(p.indexed_evaluations(), 0, "tick 3: nothing changed");
    assert_eq!(p.tick(), names(&["example:mourn"]), "tick 4: the deadline broke the debt");
}

#[test]
fn a_suspended_instance_is_not_evaluated_and_has_what_arrived_for_it_when_it_is_resumed() {
    let waits = node("example:waits", NodeKind::Observe, CondExpr::EventMatched { event_type: "example:ping".into(), scope: EventScope::Instance, role_id: None, payload_equals: BTreeMap::new(), consume: None });
    let mut p = Pair::new(vec![graph("example:g", vec![waits])]);
    let (a, b) = (p.start("example:g", "person:a"), p.start("example:g", "person:b"));
    assert_eq!(p.tick(), names(&[]), "tick 1");
    p.input("core:suspend_instance", Value::map([("instance_id", a.as_str().into())]));
    p.world.emit_event_with("example:ping", None, vec!["person:a".into()], Value::map([]));
    p.world.emit_event_with("example:ping", None, vec!["person:b".into()], Value::map([]));
    assert_eq!(p.tick_under(64), vec![(b.clone(), "example:waits".to_string())], "tick 2: both were pinged; a is suspended");
    assert_eq!(p.tick(), names(&[]), "tick 3: a is still suspended");
    assert_eq!(p.doms[INDEXED].instances[&a].matched_events.len(), 1, "a kept the ping about it while it was suspended");
    p.input("core:resume_instance", Value::map([("instance_id", a.as_str().into())]));
    assert_eq!(p.tick_under(64), vec![(a.clone(), "example:waits".to_string())], "tick 4: resumed, a acts on the ping of tick 2");
}

// ---------------------------------------------------------------------------------- what another instance changes

/// Two instances want one exclusion key (spec 15.2 step 6; 15.3: "A shared exclusion key shall have one atomic
/// reservation owner"). When the owner lets go, nothing happens in the instance that was left waiting: its
/// candidate has to be looked at again all the same.
fn stage() -> GraphDef {
    let mut perform = host_task("example:perform", CondExpr::Lit(TriBool::True));
    perform.exclusion_keys = vec!["example:stage".into()];
    graph("example:g", vec![perform])
}

#[test]
fn a_candidate_beaten_to_an_exclusion_key_is_selected_when_the_key_is_released() {
    let mut p = Pair::new(vec![stage()]);
    let (a, b) = (p.start("example:g", "person:a"), p.start("example:g", "person:b"));
    assert_eq!(p.tick_under(64), vec![(a.clone(), "example:perform".to_string())], "tick 1: both are candidates in one round; the first in instance order takes the stage");
    // The host finishes a's performance before the next epoch: b was last seen as a candidate that lost the key.
    let request = p.pending_request();
    p.input("core:record_task_result", Value::map([("request_id", request.as_str().into()), ("status", "completed".into())]));
    assert_eq!(p.tick_under(64), vec![(b.clone(), "example:perform".to_string())], "tick 2: the stage is free and b takes it");
}

#[test]
fn a_candidate_that_found_an_exclusion_key_held_is_selected_when_the_key_is_released() {
    let mut p = Pair::new(vec![stage()]);
    let (a, b) = (p.start("example:g", "person:a"), p.start("example:g", "person:b"));
    assert_eq!(p.tick_under(64), vec![(a.clone(), "example:perform".to_string())], "tick 1");
    // Two epochs pass with the key held: b is evaluated, finds it reserved, and is left.
    assert_eq!(p.tick(), names(&[]), "tick 2: a holds the stage");
    assert_eq!(p.tick(), names(&[]), "tick 3: a holds the stage");
    let request = p.pending_request();
    p.input("core:record_task_result", Value::map([("request_id", request.as_str().into()), ("status", "completed".into())]));
    assert_eq!(p.tick_under(64), vec![(b.clone(), "example:perform".to_string())], "tick 4: the stage is free and b takes it");
}

#[test]
fn a_spent_budget_leaves_the_other_candidates_for_the_next_epochs_with_no_event() {
    let mut p = Pair::new(vec![graph("example:g", vec![node("example:act", NodeKind::Observe, CondExpr::Lit(TriBool::True))])]);
    let ids = [p.start("example:g", "person:a"), p.start("example:g", "person:b"), p.start("example:g", "person:a")];
    for (tick, id) in ids.iter().enumerate() {
        assert_eq!(p.tick_under(1), vec![(id.clone(), "example:act".to_string())], "tick {}: one occurrence an epoch, in instance order", tick + 1);
    }
    assert_eq!(p.tick_under(1), vec![], "tick 4: all three have acted");
}

#[test]
fn om_r03_t2_non_dynamic_roles_with_require_available_false_stay_equivalent_when_world_adds_entity_or_fact() {
    let mut g = graph("example:g", vec![]);
    let mut fixed = RoleDef::dynamic("example:fixed_late", "envoy");
    fixed.mode = RoleMode::Fixed("envoy:1".into());
    fixed.require_available = false;
    g.add_role(fixed);

    let mut ctx = RoleDef::dynamic("example:ctx_fact", "person");
    ctx.mode = RoleMode::Context("subject".into());
    ctx.require_available = false;
    ctx.required_fact = Some("example:clue".into());
    g.add_role(ctx);

    let mut n_fixed = node("example:wait_envoy", NodeKind::Observe, CondExpr::Lit(TriBool::True));
    n_fixed.roles = vec!["example:fixed_late".into()];
    g.add_node(n_fixed);

    let mut n_ctx = node("example:wait_clue", NodeKind::Observe, CondExpr::Lit(TriBool::True));
    n_ctx.roles = vec!["example:ctx_fact".into()];
    g.add_node(n_ctx);

    let mut p = Pair::new(vec![g]);
    p.start("example:g", "person:a");
    // Tick 1: envoy:1 does not exist yet and person:a lacks example:clue -> neither selected on indexed or full scan.
    assert_eq!(p.tick(), names(&[]), "tick 1: neither role valid yet");
    // Tick 2: world adds envoy:1 (unavailable, since require_available is false!) with NO event.
    p.world.add_entity("envoy:1", "envoy", false);
    assert_eq!(p.tick(), names(&["example:wait_envoy"]), "tick 2: indexed and full scan both see envoy:1 added");
    // Tick 3: world grants example:clue to person:a with NO event.
    p.world.set_belief("person:a", "example:clue", true);
    assert_eq!(p.tick(), names(&["example:wait_clue"]), "tick 3: indexed and full scan both see required_fact satisfied");
}

#[test]
fn a_suspended_instance_s_requests_follow_their_suspension_policy() {
    // Spec 7.2 (tw 543): "Active requests shall follow their configured suspension policy."
    // Three policies from content JSON: hold (hidden from NarrativeRunner::pending_requests until resume),
    // cancel (marked CancelRequested on suspend), continue (remains dispatchable while suspended).
    use nexus::{json, ErrorCode, NarrativeRunner};
    use omen::load;

    // Invalid suspension_policy in content JSON is refused InvalidSchema.
    let bad = json::parse(r#"{"pack_id":"t:bad","graphs":{"t:g":{"suspension_policy":"bogus","nodes":[]}}}"#).unwrap();
    assert_eq!(load::content_pack(&bad).unwrap_err().code, ErrorCode::InvalidSchema);

    let pack_json = json::parse(r#"{
        "pack_id": "t:susp_policies",
        "graphs": {
            "t:hold_graph": {
                "suspension_policy": "hold",
                "nodes": [
                    {"id": "t:ask_hold", "kind": "world_action",
                     "start_effects": [{"type": "request_world_action", "action": "t:do_hold"}],
                     "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]},
                    {"id": "t:ask_override_cancel", "kind": "world_action",
                     "suspension_policy": "cancel",
                     "start_effects": [{"type": "request_world_action", "action": "t:do_cancel"}],
                     "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            },
            "t:cancel_graph": {
                "suspension_policy": "cancel",
                "nodes": [
                    {"id": "t:ask_cancel", "kind": "world_action",
                     "start_effects": [{"type": "request_world_action", "action": "t:do_cancel2"}],
                     "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            },
            "t:continue_graph": {
                "suspension_policy": "continue",
                "nodes": [
                    {"id": "t:ask_cont", "kind": "world_action",
                     "start_effects": [{"type": "request_world_action", "action": "t:do_cont"}],
                     "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            }
        }
    }"#).unwrap();
    let pack = load::content_pack(&pack_json).unwrap();
    let world = ReferenceNarrativeWorld::new("w:susp");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:susp", "w:susp", 1), pack.clone(), &world.capabilities).unwrap();
    let i_hold = dom.instantiate_graph("t:hold_graph", BTreeMap::new(), "cmd:i1").unwrap();
    let i_cancel = dom.instantiate_graph("t:cancel_graph", BTreeMap::new(), "cmd:i2").unwrap();
    let i_cont = dom.instantiate_graph("t:continue_graph", BTreeMap::new(), "cmd:i3").unwrap();
    dom.process_epoch(&world, 16).unwrap();

    // Before suspend: all 4 requests are pending and listed by NarrativeRunner::pending_requests.
    let pending_actions = |d: &OmenDomain| -> Vec<String> {
        let mut acts: Vec<String> = NarrativeRunner::pending_requests(d)
            .into_iter()
            .map(|v| v.get("action_type").and_then(Value::as_str).unwrap().to_string())
            .collect();
        acts.sort();
        acts
    };
    assert_eq!(pending_actions(&dom), vec!["t:do_cancel", "t:do_cancel2", "t:do_cont", "t:do_hold"]);

    // Suspend all three instances.
    dom.submit_input("cmd:s1", "core:suspend_instance", None, Value::map([("instance_id", i_hold.as_str().into())])).unwrap();
    dom.submit_input("cmd:s2", "core:suspend_instance", None, Value::map([("instance_id", i_cancel.as_str().into())])).unwrap();
    dom.submit_input("cmd:s3", "core:suspend_instance", None, Value::map([("instance_id", i_cont.as_str().into())])).unwrap();

    // Only t:do_cont (Continue) stays dispatchable while suspended!
    // t:do_hold (Hold) is still Pending in outbox, hidden from NarrativeRunner::pending_requests until resume.
    // t:do_cancel (node override Cancel) and t:do_cancel2 (graph Cancel) are CancelRequested!
    assert_eq!(pending_actions(&dom), vec!["t:do_cont"]);
    let status_of = |d: &OmenDomain, act: &str| d.outbox.values().find(|r| r.action_type == act).unwrap().status;
    assert_eq!(status_of(&dom, "t:do_hold"), omen::RequestStatus::Pending);
    assert_eq!(status_of(&dom, "t:do_cancel"), omen::RequestStatus::CancelRequested);
    assert_eq!(status_of(&dom, "t:do_cancel2"), omen::RequestStatus::CancelRequested);
    assert_eq!(status_of(&dom, "t:do_cont"), omen::RequestStatus::Pending);

    // Save/restore while suspended preserves the held/cancelled/continued dispositions.
    let cp = dom.export_checkpoint();
    let mut restored = OmenDomain::create_domain(DomainConfig::new("d:susp", "w:susp", 1), pack, &world.capabilities).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    assert_eq!(pending_actions(&restored), vec!["t:do_cont"]);
    assert_eq!(status_of(&restored, "t:do_hold"), omen::RequestStatus::Pending);
    assert_eq!(status_of(&restored, "t:do_cancel"), omen::RequestStatus::CancelRequested);

    // Resuming i_hold makes t:do_hold dispatchable again, while t:do_cancel stays CancelRequested.
    restored.submit_input("cmd:r1", "core:resume_instance", None, Value::map([("instance_id", i_hold.as_str().into())])).unwrap();
    assert_eq!(pending_actions(&restored), vec!["t:do_cont", "t:do_hold"]);
    assert_eq!(status_of(&restored, "t:do_cancel"), omen::RequestStatus::CancelRequested);
    restored.check_invariants().unwrap();
}

// ------------------------------------------------------------------------------------------------- relationships

/// A role with the one entity the instance's context names under its own id.
fn party(id: &str) -> RoleDef {
    let mut r = RoleDef::dynamic(id, "person");
    r.mode = RoleMode::Context(id.into());
    r.replacement_allowed = false;
    r
}

fn trusts(source: &str, target: &str, min_value: i64) -> CondExpr {
    CondExpr::RelationshipAtLeast { source_role: source.into(), target_role: target.into(), dimension: "example:trust".into(), min_value }
}

/// Two people: a favor when the giver trusts the receiver enough, forbidden while the receiver's grudge holds.
fn favor() -> GraphDef {
    let mut n = node("example:favor", NodeKind::Observe, trusts("example:giver", "example:receiver", 60));
    n.roles = vec!["example:giver".into(), "example:receiver".into()];
    let mut g = graph("example:favor", vec![n]);
    g.add_role(party("example:giver"));
    g.add_role(party("example:receiver"));
    let grudge = CondExpr::RelationshipAtLeast { source_role: "example:receiver".into(), target_role: "example:giver".into(), dimension: "example:grudge".into(), min_value: 1 };
    g.add_constraint(ConstraintDef { id: "example:grudge".into(), target_node: None, condition: grudge, hard: true, soft_penalty: 0, reason_code: "GRUDGE".into(), ..ConstraintDef::default() });
    g
}

impl Pair {
    fn start_between(&mut self, giver: &str, receiver: &str) -> String {
        let command = self.next_command();
        let context = BTreeMap::from([("example:giver".into(), Value::from(giver)), ("example:receiver".into(), Value::from(receiver))]);
        let ids: Vec<String> = self.doms.iter_mut().map(|d| d.instantiate_graph("example:favor", context.clone(), &command).unwrap()).collect();
        assert_eq!(ids[INDEXED], ids[FULL]);
        ids[FULL].clone()
    }
}

#[test]
fn a_relationship_wakes_only_the_stories_that_read_that_pair_that_way_round() {
    let mut p = Pair::new(vec![favor()]);
    for i in 0..20 {
        p.world.add_entity(&format!("person:{i}"), "person", true);
    }
    // Everyone gives to person:a, so one end is shared by every story; and one story runs the other way round.
    let stories: Vec<String> = (0..20).map(|i| p.start_between(&format!("person:{i}"), "person:a")).collect();
    let back = p.start_between("person:a", "person:3");
    assert!(p.tick().is_empty());
    assert!(p.tick().is_empty());
    assert_eq!(p.indexed_evaluations(), 0, "nothing changed, nothing is read");

    p.world.set_relationship("person:3", "person:a", "example:liking", 100);
    assert!(p.tick().is_empty());
    assert_eq!(p.indexed_evaluations(), 0, "another dimension of the pair");
    p.world.set_relationship("person:3", "person:a", "example:trust", 59);
    assert!(p.tick().is_empty());
    assert_eq!(p.indexed_evaluations(), 1, "the one story about the pair that way round, and the value falls short");
    p.world.set_relationship("person:3", "person:a", "example:trust", 60);
    p.world.set_relationship("person:a", "person:3", "example:grudge", 1);
    assert!(p.tick().is_empty(), "the grudge, held the other way round, forbids it");
    p.world.set_relationship("person:a", "person:3", "example:grudge", 0);
    let select = |instance: &String| vec![(instance.clone(), "example:favor".to_string())];
    assert_eq!(p.tick_under(64), select(&stories[3]), "lifting the grudge is the only thing that changed");
    p.world.set_relationship("person:a", "person:3", "example:trust", 90);
    assert_eq!(p.tick_under(64), select(&back));

    // A party who is away when the value changes: the story is told of it when they are back.
    p.world.set_available("person:7", false);
    p.world.set_relationship("person:7", "person:a", "example:trust", 80);
    assert!(p.tick().is_empty());
    p.world.set_available("person:7", true);
    assert_eq!(p.tick_under(64), select(&stories[7]));
}

#[test]
fn a_relationship_is_never_missed_when_the_world_cannot_account_for_every_write() {
    let mut p = Pair::new(vec![favor()]);
    for i in 0..4 {
        p.world.add_entity(&format!("person:{i}"), "person", true);
    }
    let stories: Vec<String> = (0..4).map(|i| p.start_between(&format!("person:{i}"), "person:a")).collect();
    let select = |instance: &String| vec![(instance.clone(), "example:favor".to_string())];
    assert!(p.tick().is_empty());
    // More writes than the world remembers, the one that matters first.
    p.world.set_relationship("person:0", "person:a", "example:trust", 60);
    for n in 0..1000 {
        p.world.set_relationship("person:b", "person:a", "example:trust", n);
    }
    assert_eq!(p.tick_under(64), select(&stories[0]));
    // A write around the world's own doors.
    p.world.relationships.insert(("person:1".into(), "person:a".into(), "example:trust".into()), 60);
    assert_eq!(p.tick_under(64), select(&stories[1]));
    // A narrative restored from its checkpoint holds no place in the world's history.
    p.world.set_relationship("person:2", "person:a", "example:trust", 60);
    for d in &mut p.doms {
        let saved = d.export_checkpoint();
        d.restore_checkpoint(&saved).unwrap();
    }
    assert_eq!(p.tick_under(64), select(&stories[2]));
    // Another world in place of the first: the same writes, in a history the narrative has not followed.
    let mut other = ReferenceNarrativeWorld::new("world:cases");
    other.tick = p.world.tick;
    for (id, e) in p.world.entities.iter() {
        other.add_entity(id, &e.etype, e.available);
    }
    for ((from, to, dimension), value) in p.world.relationships.iter() {
        other.set_relationship(from, to, dimension, *value);
    }
    other.set_relationship("person:3", "person:a", "example:trust", 60);
    p.world = other;
    assert_eq!(p.tick_under(64), select(&stories[3]));
}

#[test]
fn indexed_relationships_follow_the_full_scan_through_random_changes() {
    for seed in 1..=8u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut roll = |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        let mut g = favor();
        let favor = g.nodes.get_mut("example:favor").unwrap();
        favor.repeat.max_count = 1000;
        favor.repeat.cooldown_ticks = 2;
        let mut p = Pair::new(vec![g]);
        let who = |n: u64| format!("person:{n}");
        for n in 0..6 {
            p.world.add_entity(&who(n), "person", true);
        }
        for _ in 0..12 {
            let (a, b) = (roll(6), roll(6));
            p.start_between(&who(a), &who(b));
        }
        let mut selected = 0;
        for _ in 0..80 {
            for _ in 0..roll(4) {
                let (a, b, v) = (who(roll(6)), who(roll(6)), roll(100) as i64);
                match roll(6) {
                    0 => p.world.set_available(&a, v < 70),
                    1 => p.world.set_relationship(&a, &b, "example:grudge", v % 2),
                    2 => drop(p.world.relationships.remove(&(a, b, "example:trust".to_string()))),
                    _ => p.world.set_relationship(&a, &b, "example:trust", v),
                }
            }
            // Holds the index to the full scan: the same result, journal and state hash each tick.
            selected += p.tick().len();
        }
        assert!(selected > 5, "seed {seed}: the walk selects something to compare, {selected}");
    }
}
