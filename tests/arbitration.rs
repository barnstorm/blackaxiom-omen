//! OM-02.T1 to T3 and OM-04.T2: two developments whose obligations and outcomes conflict over one exclusion key
//! are arbitrated by the configured policy (base priority, score terms, exclusion keys, obligation thresholds and
//! deadlines; spec 15, 17), the same way on every run and on both evaluation paths, and the trace explains the
//! choice and the deferral (spec 24.1, 24.2). What the outcome changes in the world is asked of the world through
//! the outbox and is true in the narrative only when the world says so (spec 16).
//!
//! Two suits want one court. Each opens an obligation to be heard when it is filed. A hearing holds the court
//! while the world decides the award it asks for.

use nexus::Value;
use omen::{
    CandidateStatus, CondExpr, ContentPack, DeadlineDisposition, DomainConfig, EpochResult, EscalationStep, GraphDef, InstanceStatus, NarrativeEffect, NodeDef, NodeKind,
    ObligationDef, ObligationStatus, OccurrenceStatus, OmenDomain, OutcomeDef, ReferenceNarrativeWorld, RepeatPolicy, RepeatScope, RoleDef, RoleMode, ScoreTerms, TriBool,
};
use std::collections::BTreeMap;

const FILE: &str = "example:file";
const HEARING: &str = "example:hearing";
const CONCEDE: &str = "example:concede";
const COURT: &str = "example:court";

/// A suit: filed, then heard when the court is free (and, if `court_must_open`, open), or conceded when the
/// obligation to be heard has lapsed. `priority` is the hearing's base priority; the obligation presses for the
/// hearing `press_after` ticks after filing and lapses at its deadline.
fn suit(id: &str, priority: i64, press_after: i64, deadline_ticks: i64, court_must_open: bool) -> GraphDef {
    let mut g = GraphDef::new(id, 1);
    let mut claimant = RoleDef::dynamic("example:claimant", "person");
    claimant.mode = RoleMode::Context("subject".into());
    claimant.require_available = false;
    g.add_role(claimant);

    let mut file = NodeDef::new(FILE, "arc", NodeKind::Narrative);
    file.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(file);

    let mut hearing = NodeDef::new(HEARING, "arc", NodeKind::WorldAction);
    hearing.roles = vec!["example:claimant".into()];
    let mut needs = vec![CondExpr::ObligationIs { obligation_def_id: "example:be_heard".into(), status: ObligationStatus::Open }];
    if court_must_open {
        needs.push(CondExpr::EventOccurred { event_type: "example:court_opens".into() });
    }
    hearing.eligibility = CondExpr::All(needs);
    hearing.priority = priority;
    hearing.exclusion_keys = vec![COURT.into()];
    hearing.repeat = RepeatPolicy { scope: RepeatScope::Instance, max_count: 2, cooldown_ticks: 0, count_on_select: true };
    hearing.start_effects = vec![NarrativeEffect::RequestWorldAction { action_type: "example:award".into(), actor_role: Some("example:claimant".into()), parameters: Value::map([]) }];
    hearing.outcomes = vec![
        OutcomeDef {
            id: "upheld".into(),
            when: CondExpr::RequestResultIs { expected: "completed".into() },
            order: Some(1),
            effects: vec![
                NarrativeEffect::EstablishAssertion { proposition: "example:awarded".into(), perspective: "narrator".into() },
                NarrativeEffect::DisposeObligation { obligation_def_id: "example:be_heard".into(), disposition: "heard".into(), terminal_status: ObligationStatus::Fulfilled },
            ],
        },
        OutcomeDef { id: "refused".into(), when: CondExpr::RequestResultIs { expected: "failed".into() }, order: Some(2), effects: vec![] },
    ];
    g.add_node(hearing);

    let mut concede = NodeDef::new(CONCEDE, "arc", NodeKind::Narrative);
    concede.eligibility = CondExpr::ObligationIs { obligation_def_id: "example:be_heard".into(), status: ObligationStatus::Broken };
    concede.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(concede);

    g.add_obligation(ObligationDef {
        id: "example:be_heard".into(),
        open_on: FILE.into(),
        permitted_dispositions: vec!["heard".into(), "lapsed".into()],
        deadline_ticks,
        escalation: vec![EscalationStep { id: "press".into(), after_ticks: press_after, urgency_delta: 25, target_node: Some(HEARING.into()), activate_gate: None }],
        closure_required: true,
    });
    g.deadline_dispositions.insert("example:be_heard".into(), DeadlineDisposition { disposition: "lapsed".into(), status: ObligationStatus::Broken });
    g.completion_condition = CondExpr::Any(vec![
        CondExpr::NodeOutcomeIs { node_id: HEARING.into(), outcome_id: "upheld".into() },
        CondExpr::NodeOutcomeIs { node_id: CONCEDE.into(), outcome_id: "ok".into() },
    ]);
    g
}

/// The world, a domain over the two suits on the chosen path, and the two instances: the petty suit, started
/// first, and the grave one.
struct Case {
    world: ReferenceNarrativeWorld,
    dom: OmenDomain,
    petty: String,
    grave: String,
    command: u64,
}

impl Case {
    fn new(indexed: bool, petty: GraphDef, grave: GraphDef) -> Self {
        let mut world = ReferenceNarrativeWorld::new("world:court");
        world.add_entity("person:p", "person", true);
        world.add_entity("person:g", "person", true);
        let mut pack = ContentPack::new("example:suits", "1");
        pack.add_graph(petty);
        pack.add_graph(grave);
        let mut cfg = DomainConfig::new("dom:court", "world:court", 1);
        cfg.indexed_routing = indexed;
        let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
        let petty = dom.instantiate_graph("example:petty", BTreeMap::from([("subject".to_string(), Value::from("person:p"))]), "start:petty").unwrap();
        let grave = dom.instantiate_graph("example:grave", BTreeMap::from([("subject".to_string(), Value::from("person:g"))]), "start:grave").unwrap();
        assert!(petty < grave, "the petty suit is first in instance order");
        Case { world, dom, petty, grave, command: 0 }
    }

    /// The next tick and an epoch: what it selected, as `(instance, node)`, and its result.
    fn tick(&mut self) -> (Vec<(String, String)>, EpochResult) {
        self.world.advance_tick(1);
        let before = self.dom.journal.len();
        let r = self.dom.process_epoch(&self.world, 16).unwrap();
        let selected = self.dom.journal[before..].iter().filter(|e| e.event_type == "node.selected").map(|e| (e.instance_id.clone(), e.node_id.clone().unwrap())).collect();
        (selected, r)
    }

    /// The world's answer to the award the hearing of `instance` asked for.
    fn world_answers(&mut self, instance: &str, status: &str) {
        let request = self.dom.read_pending_requests(Some("world")).into_iter().find(|r| r.instance_id == instance).expect("the hearing asked the world");
        self.command += 1;
        let payload = Value::map([("request_id", request.request_id.as_str().into()), ("status", status.into())]);
        self.dom.submit_input(&format!("world:answer:{}", self.command), "core:record_task_result", None, payload).unwrap();
    }

    /// The latest occurrence of `node` in `instance`.
    fn occurrence(&self, instance: &str, node: &str) -> omen::Occurrence {
        self.dom.instances[instance].occurrences.values().filter(|o| o.node_id == node).max_by_key(|o| o.selected_tick).cloned().unwrap_or_else(|| panic!("{instance} has no {node}"))
    }

    fn deferred(&self, r: &EpochResult, instance: &str, node: &str) -> String {
        r.deferred.iter().find(|(i, n, _)| i == instance && n == node).map(|(_, _, why)| why.clone()).unwrap_or_else(|| panic!("{node} of {instance} is not deferred: {:?}", r.deferred))
    }

    fn awarded(&self, instance: &str) -> bool {
        self.dom.instances[instance].assertions.values().any(|a| a.proposition == "example:awarded" && a.active)
    }

    fn obligation(&self, instance: &str) -> omen::ObligationRecord {
        self.dom.instances[instance].obligations.values().next().unwrap().clone()
    }
}

fn pair(instance: &str, node: &str) -> (String, String) {
    (instance.to_string(), node.to_string())
}

/// What a trace's ranking says: `(instance, node, score)`, in order.
fn ranking(trace: &omen::SelectionExplanation) -> Vec<(String, String, i64)> {
    trace.ranking.iter().map(|c| (c.instance_id.clone(), c.node_id.clone(), c.score)).collect()
}

/// Priority first, then the score's other terms, then instance order; one holder of the key at a time; and the
/// world decides the award. Returns the domain for the comparison between runs and paths.
fn priority_then_score_then_instance_order(indexed: bool) -> OmenDomain {
    let mut c = Case::new(indexed, suit("example:petty", 10, 40, 50, false), suit("example:grave", 20, 40, 50, false));
    let (petty, grave) = (c.petty.clone(), c.grave.clone());
    let world_revision = c.world.revision;

    // Tick 1. Both are filed; then both hearings are candidates for the one court. The grave suit's base priority
    // is higher, and it is heard although the petty suit is first in instance order.
    let (selected, r) = c.tick();
    assert_eq!(selected, vec![pair(&petty, FILE), pair(&grave, FILE), pair(&grave, HEARING)]);
    assert_eq!(c.deferred(&r, &petty, HEARING), "EXCLUSION_RESERVED", "the petty hearing passed every check of its own and the court is taken");
    let heard = c.occurrence(&grave, HEARING);
    assert_eq!(c.dom.reservations.get(COURT), Some(&heard.occurrence_id), "one owner of the key (spec 15.3)");

    // The trace explains the choice: the alternatives, in ranking order, with the terms of each score, and what
    // the selection reserved.
    let trace = c.dom.explain_selection(&heard.occurrence_id).unwrap();
    assert_eq!(ranking(trace), vec![(grave.clone(), HEARING.to_string(), 19), (petty.clone(), HEARING.to_string(), 9)]);
    assert_eq!((trace.score, trace.alternatives_evaluated, trace.reserved.clone()), (19, 2, vec![COURT.to_string()]));
    // A node costs one unless its content says otherwise.
    let no_adjustment = |base_priority: i64| ScoreTerms { base_priority, cost_penalty: 1, ..ScoreTerms::default() };
    assert_eq!((trace.ranking[0].terms, trace.ranking[1].terms), (no_adjustment(20), no_adjustment(10)));
    // And the deferral: the petty hearing is eligible, deferred, and the owner of the key is named.
    let waiting = c.dom.explain_candidate(&petty, HEARING, &c.world).unwrap();
    assert_eq!((waiting.status, waiting.reason.as_str()), (CandidateStatus::Deferred, "EXCLUSION_RESERVED"));
    assert_eq!(waiting.exclusion_owners, vec![(COURT.to_string(), heard.occurrence_id.clone())]);
    assert_eq!(waiting.eval.value, TriBool::True, "its eligibility passed (spec 24.1: \"Eligibility passed but scheduling did not select the candidate\")");

    // OMEN has asked the world for the award and has not made it: one request to the world, naming the claimant;
    // no award in the narrative; the obligation open; the world untouched.
    let asked = c.dom.read_pending_requests(Some("world"));
    assert_eq!(asked.len(), 1);
    assert_eq!((asked[0].action_type.as_str(), asked[0].parameters.get("actor_id").and_then(Value::as_str)), ("example:award", Some("person:g")));
    assert!(!c.awarded(&grave) && c.obligation(&grave).status == ObligationStatus::Open);
    assert_eq!(c.world.revision, world_revision, "nothing in the world changed by the narrative's hand");

    // The world refuses the award. The hearing fails with the outcome the content declares for a refusal: no
    // award, the obligation still open, the court free.
    c.world_answers(&grave, "failed");
    let refused = c.occurrence(&grave, HEARING);
    assert_eq!((refused.status, refused.outcome_id.as_deref()), (OccurrenceStatus::Failed, Some("refused")));
    assert!(!c.awarded(&grave) && c.obligation(&grave).status == ObligationStatus::Open);
    assert!(c.dom.reservations.is_empty());

    // Tick 2. Both hearings are candidates again. The grave suit has been heard once: its recurrence penalty
    // brings it level with the petty suit, and the tie goes to the first in instance order.
    let (selected, r) = c.tick();
    assert_eq!(selected, vec![pair(&petty, HEARING)]);
    assert_eq!(c.deferred(&r, &grave, HEARING), "EXCLUSION_RESERVED");
    let trace = c.dom.explain_selection(&c.occurrence(&petty, HEARING).occurrence_id).unwrap();
    assert_eq!(ranking(trace), vec![(petty.clone(), HEARING.to_string(), 9), (grave.clone(), HEARING.to_string(), 9)]);
    assert_eq!(trace.ranking[1].terms, ScoreTerms { base_priority: 20, recurrence_penalty: 10, cost_penalty: 1, ..ScoreTerms::default() });
    assert!(trace.ranking.iter().all(|c| c.terms.score() == c.score), "the terms are the score");

    // Tick 3: the court is held and nothing is selected; the deferred development stays eligible.
    let (selected, r) = c.tick();
    assert!(selected.is_empty());
    assert_eq!(c.deferred(&r, &grave, HEARING), "EXCLUSION_RESERVED");

    // The world grants the petty award: now it is in the narrative, the obligation is fulfilled and the suit is
    // complete. Tick 4: the court is free and the grave suit, deferred until now, is heard.
    c.world_answers(&petty, "completed");
    assert!(c.awarded(&petty));
    assert_eq!((c.obligation(&petty).status, c.obligation(&petty).disposition), (ObligationStatus::Fulfilled, Some("heard".to_string())));
    let (selected, _) = c.tick();
    assert_eq!(selected, vec![pair(&grave, HEARING)]);
    assert_eq!(c.dom.instances[&petty].status, InstanceStatus::Resolved);
    c.world_answers(&grave, "completed");
    let (selected, _) = c.tick();
    assert!(selected.is_empty());
    assert!(c.awarded(&grave));
    assert_eq!(c.dom.instances[&grave].status, InstanceStatus::Resolved);
    assert_eq!(c.world.revision, world_revision);
    c.dom.check_invariants().unwrap();
    c.dom
}

/// The obligations decide: the one that presses sooner outranks a higher base priority, the key it holds is not
/// taken from it by a later, higher score, and the obligation whose deadline passes while its development waits
/// takes its declared disposition, which ends the conflict.
fn obligation_thresholds_and_deadlines_decide(indexed: bool) -> OmenDomain {
    // The petty suit presses 2 ticks after filing and may wait 20. The grave suit presses after 5 and lapses at 6.
    let mut c = Case::new(indexed, suit("example:petty", 10, 2, 20, true), suit("example:grave", 20, 5, 6, true));
    let (petty, grave) = (c.petty.clone(), c.grave.clone());

    let (selected, r) = c.tick();
    assert_eq!(selected, vec![pair(&petty, FILE), pair(&grave, FILE)], "tick 1: filed; the court is not open");
    assert_eq!((c.deferred(&r, &petty, HEARING), c.deferred(&r, &grave, HEARING)), ("ELIGIBILITY_FALSE".to_string(), "ELIGIBILITY_FALSE".to_string()));
    assert_eq!((c.obligation(&petty).deadline_tick, c.obligation(&grave).deadline_tick), (21, 7));
    assert!(c.tick().0.is_empty(), "tick 2");
    assert!(c.tick().0.is_empty(), "tick 3: the petty obligation presses");
    assert_eq!(c.dom.instances[&petty].urgency_adjustments.get(HEARING), Some(&25));

    // Tick 4: the court opens. The petty suit's obligation has pressed and the grave one's has not: the urgency
    // outranks the grave suit's higher base priority.
    c.world.advance_tick(1);
    c.world.emit_event("example:court_opens", Value::map([]));
    let before = c.dom.journal.len();
    let r = c.dom.process_epoch(&c.world, 16).unwrap();
    let selected: Vec<(String, String)> = c.dom.journal[before..].iter().filter(|e| e.event_type == "node.selected").map(|e| (e.instance_id.clone(), e.node_id.clone().unwrap())).collect();
    assert_eq!(selected, vec![pair(&petty, HEARING)], "tick 4");
    assert_eq!(c.deferred(&r, &grave, HEARING), "EXCLUSION_RESERVED");
    let held = c.occurrence(&petty, HEARING);
    let trace = c.dom.explain_selection(&held.occurrence_id).unwrap();
    assert_eq!(ranking(trace), vec![(petty.clone(), HEARING.to_string(), 34), (grave.clone(), HEARING.to_string(), 19)]);
    assert_eq!(trace.ranking[0].terms, ScoreTerms { base_priority: 10, urgency_adjustment: 25, cost_penalty: 1, ..ScoreTerms::default() });

    // Tick 5, and tick 6, when the grave obligation presses too: its hearing would now outrank the petty one
    // (44 against 34), and the court is held. A hard exclusion is not arbitrated away by a score.
    for tick in 5..=6 {
        let (selected, r) = c.tick();
        assert!(selected.is_empty(), "tick {tick}");
        assert_eq!(c.deferred(&r, &grave, HEARING), "EXCLUSION_RESERVED", "tick {tick}");
    }
    assert_eq!(c.dom.instances[&grave].urgency_adjustments.get(HEARING), Some(&25));
    let waiting = c.dom.explain_candidate(&grave, HEARING, &c.world).unwrap();
    assert_eq!((waiting.status, waiting.exclusion_owners.clone()), (CandidateStatus::Deferred, vec![(COURT.to_string(), held.occurrence_id.clone())]));
    assert_eq!(c.dom.reservations.get(COURT), Some(&held.occurrence_id));

    // Tick 7: the grave obligation's deadline, with the court still held. It is not left open and waiting, and
    // not closed in silence: it lapses, as its definition declares, and the grave suit concedes.
    let (selected, r) = c.tick();
    assert_eq!(selected, vec![pair(&grave, CONCEDE)], "tick 7");
    let lapsed = c.obligation(&grave);
    assert_eq!((lapsed.status, lapsed.disposition.as_deref(), lapsed.deadline_expired_tick), (ObligationStatus::Broken, Some("lapsed"), Some(7)));
    let of_grave: Vec<&str> = c.dom.journal.iter().filter(|e| e.instance_id == grave && e.event_type.starts_with("obligation.")).map(|e| e.event_type.as_str()).collect();
    assert_eq!(of_grave, vec!["obligation.opened", "obligation.escalated", "obligation.deadline_expired", "obligation.disposed"]);
    assert_eq!(c.dom.instances[&grave].status, InstanceStatus::Resolved, "the conflict is over for the grave suit");
    assert!(r.deferred.iter().all(|(i, _, _)| *i != grave), "an instance that has ended has no candidates");
    assert!(c.occurrence(&grave, CONCEDE).status == OccurrenceStatus::Resolved && !c.awarded(&grave));
    assert_eq!(c.dom.instances[&grave].occurrences.values().filter(|o| o.node_id == HEARING).count(), 0, "the grave suit was never heard");

    // Tick 8: the world grants the petty award. Its obligation is fulfilled well before its own deadline.
    c.world_answers(&petty, "completed");
    assert!(c.tick().0.is_empty(), "tick 8");
    let heard = c.obligation(&petty);
    assert_eq!((heard.status, heard.disposition.as_deref(), heard.deadline_expired_tick), (ObligationStatus::Fulfilled, Some("heard"), None));
    assert!(c.awarded(&petty));
    assert_eq!(c.dom.instances[&petty].status, InstanceStatus::Resolved);
    assert!(c.dom.reservations.is_empty());
    c.dom.check_invariants().unwrap();
    c.dom
}

/// The same inputs give the same arbitration: run twice, and on the index and the full scan.
fn same(a: &OmenDomain, b: &OmenDomain, what: &str) {
    assert_eq!(a.journal, b.journal, "{what}: the same journal");
    assert_eq!(a.state_hash(), b.state_hash(), "{what}: the same state hash");
    let traces = |d: &OmenDomain| d.instances.values().flat_map(|i| i.occurrences.keys()).map(|o| d.explain_selection(o).cloned()).collect::<Vec<_>>();
    assert_eq!(traces(a), traces(b), "{what}: the same selection traces");
}

#[test]
fn two_instances_that_want_one_exclusion_key_are_ordered_by_priority_then_score_then_instance_and_the_trace_explains_it() {
    let first = priority_then_score_then_instance_order(true);
    same(&first, &priority_then_score_then_instance_order(true), "a second run");
    same(&first, &priority_then_score_then_instance_order(false), "the full scan");
}

#[test]
fn conflicting_obligations_are_arbitrated_by_their_thresholds_and_deadlines_and_a_held_key_is_respected() {
    let first = obligation_thresholds_and_deadlines_decide(true);
    same(&first, &obligation_thresholds_and_deadlines_decide(true), "a second run");
    same(&first, &obligation_thresholds_and_deadlines_decide(false), "the full scan");
}

/// OM-02.T3: "A bounded workload does not exceed the configured occurrence budget." The domain's own limit holds
/// whatever budget the host offers, and the trace says how much of it each selection found used.
#[test]
fn the_configured_occurrence_budget_bounds_every_epoch_and_the_trace_records_its_use() {
    let mut g = GraphDef::new("example:many", 1);
    for k in 0..5 {
        let mut n = NodeDef::new(&format!("example:n{k}"), "arc", NodeKind::Observe);
        n.priority = 10 - k;
        n.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
        g.add_node(n);
    }
    g.completion_condition = CondExpr::Lit(TriBool::False);
    let mut world = ReferenceNarrativeWorld::new("world:court");
    let mut pack = ContentPack::new("example:many_pack", "1");
    pack.add_graph(g);
    let mut cfg = DomainConfig::new("dom:court", "world:court", 1);
    cfg.max_occurrences_per_epoch = 2;
    let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    let inst = dom.instantiate_graph("example:many", BTreeMap::new(), "start").unwrap();
    let mut per_epoch = Vec::new();
    for _ in 0..4 {
        world.advance_tick(1);
        let r = dom.process_epoch(&world, 100).unwrap();
        per_epoch.push((r.occurrences_selected, r.work_limit_reached, r.deferred.iter().filter(|d| d.2 == "WORK_LIMIT_REACHED").count()));
    }
    assert_eq!(per_epoch, vec![(2, true, 3), (2, true, 1), (1, false, 0), (0, false, 0)], "never more than two an epoch, in priority order, and all five in the end");
    let order: Vec<(String, usize)> = {
        let mut occurrences: Vec<&omen::Occurrence> = dom.instances[&inst].occurrences.values().collect();
        occurrences.sort_by_key(|o| (o.selected_tick, std::cmp::Reverse(dom.explain_selection(&o.occurrence_id).unwrap().score)));
        occurrences.iter().map(|o| (o.node_id.clone(), dom.explain_selection(&o.occurrence_id).unwrap().budget_used)).collect()
    };
    let expected: Vec<(String, usize)> = [("example:n0", 0), ("example:n1", 1), ("example:n2", 0), ("example:n3", 1), ("example:n4", 0)].iter().map(|(n, used)| (n.to_string(), *used)).collect();
    assert_eq!(order, expected, "each selection's trace says how many occurrences the epoch had selected before it");
}

/// A queue at one desk: a loud development (base priority 30) and a quiet one (10), both repeatable, one selection
/// an epoch. The domain's score policy is `policy`.
fn queue(policy: omen::ScorePolicy, quiet_priority: i64) -> (ReferenceNarrativeWorld, OmenDomain, String) {
    let mut g = GraphDef::new("example:queue", 1);
    for (id, priority) in [("example:loud", 30), ("example:quiet", quiet_priority)] {
        let mut n = NodeDef::new(id, "arc", NodeKind::Narrative);
        n.priority = priority;
        n.cost = 0;
        n.repeat = RepeatPolicy { scope: RepeatScope::Instance, max_count: 100, cooldown_ticks: 0, count_on_select: true };
        n.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
        g.add_node(n);
    }
    g.completion_condition = CondExpr::Lit(TriBool::False);
    let world = ReferenceNarrativeWorld::new("world:court");
    let mut pack = ContentPack::new("example:queue_pack", "1");
    pack.add_graph(g);
    let mut cfg = DomainConfig::new("dom:court", "world:court", 1);
    cfg.max_occurrences_per_epoch = 1;
    cfg.score = policy;
    let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    let inst = dom.instantiate_graph("example:queue", BTreeMap::new(), "start").unwrap();
    (world, dom, inst)
}

/// The node each of `ticks` epochs selected, one tick apart.
fn served(world: &mut ReferenceNarrativeWorld, dom: &mut OmenDomain, ticks: usize) -> Vec<String> {
    (0..ticks)
        .map(|_| {
            world.advance_tick(1);
            let before = dom.journal.len();
            dom.process_epoch(world, 16).unwrap();
            dom.journal[before..].iter().find(|e| e.event_type == "node.selected").map(|e| e.node_id.clone().unwrap()).unwrap_or_default()
        })
        .collect()
}

/// OM-02.T1: "Competing eligible developments are selected in the order required by the configured policy" (spec
/// 15.1: "Use the following reference score with integer terms and configured weights ... Define the range and
/// maximum value of every term. Clamp or reject overflow according to the numeric configuration"; 15.2: "Age
/// adjustment shall be bounded. A candidate shall not gain priority solely because a host repeatedly calls a
/// query").
#[test]
fn configured_weights_and_a_bounded_age_term_change_the_order_and_an_overflowing_term_is_clamped_or_refused() {
    use omen::{ScoreOverflow, ScorePolicy};
    let loud = |n: usize| vec!["example:loud".to_string(); n];
    // No recurrence penalty and no age weight: the loud development is served every time.
    let flat = ScorePolicy { recurrence_weight: 0, age_weight: 0, ..ScorePolicy::default() };
    let (mut world, mut dom, _) = queue(flat.clone(), 10);
    assert_eq!(served(&mut world, &mut dom, 6), loud(6));

    // Six points a tick of waiting, up to five ticks. The loud one, served every tick, is eligible again at once
    // and has waited one tick each time (36); the quiet one has waited five ticks at tick 6 and scores 10 + 30 = 40,
    // and is served; then it waits again.
    let aging = ScorePolicy { age_weight: 6, max_age_ticks: 5, ..flat.clone() };
    let (mut world, mut dom, inst) = queue(aging.clone(), 10);
    let mut order = served(&mut world, &mut dom, 3);
    // Repeated epochs at one tick do not age a candidate: three more at tick 3 select nothing (no budget) and the
    // order is unchanged.
    for _ in 0..3 {
        assert_eq!(dom.process_epoch(&world, 0).unwrap().occurrences_selected, 0);
    }
    order.extend(served(&mut world, &mut dom, 4));
    let expected: Vec<String> = ["loud", "loud", "loud", "loud", "loud", "quiet", "loud"].iter().map(|n| format!("example:{n}")).collect();
    assert_eq!(order, expected);
    // The trace records the age term: at tick 4 the quiet one had waited three ticks (18), at tick 6 five (30).
    let selected: Vec<&omen::Occurrence> = {
        let mut o: Vec<&omen::Occurrence> = dom.instances[&inst].occurrences.values().collect();
        o.sort_by_key(|o| o.selected_tick);
        o
    };
    let quiet_terms = |tick: i64| {
        let occ = selected.iter().find(|o| o.selected_tick == tick).unwrap();
        dom.explain_selection(&occ.occurrence_id).unwrap().ranking.iter().find(|c| c.node_id == "example:quiet").unwrap().terms
    };
    assert_eq!(quiet_terms(4), ScoreTerms { base_priority: 10, urgency_adjustment: 0, obligation_adjustment: 0, context_adjustment: 0, age_adjustment: 18, recurrence_penalty: 0, cost_penalty: 0 });
    assert_eq!(quiet_terms(6).age_adjustment, 30);
    assert_eq!(quiet_terms(7).age_adjustment, 6, "served at tick 6 and eligible again at once, it has waited one tick at tick 7");
    let loud_terms = selected.iter().find(|o| o.selected_tick == 7).map(|o| dom.explain_selection(&o.occurrence_id).unwrap().ranking[0].terms).unwrap();
    assert_eq!(loud_terms.age_adjustment, 12, "passed over at tick 6, the loud one has waited two ticks at tick 7");
    // The age term is bounded: two ticks at most give 12, and 22 never passes the loud one's 36.
    let (mut world, mut dom, _) = queue(ScorePolicy { max_age_ticks: 2, ..aging }, 10);
    assert_eq!(served(&mut world, &mut dom, 8), loud(8));

    // A term past the configured range: clamped to the range, or the candidate refused, as configured.
    let huge = 5_000_000;
    let limited = |overflow| ScorePolicy { term_limit: 1_000_000, overflow, ..flat.clone() };
    let (mut world, mut dom, inst) = queue(limited(ScoreOverflow::Clamp), huge);
    assert_eq!(served(&mut world, &mut dom, 1), vec!["example:quiet".to_string()]);
    let occ = dom.instances[&inst].occurrences.values().next().unwrap().occurrence_id.clone();
    let trace = dom.explain_selection(&occ).unwrap();
    assert_eq!((trace.ranking[0].terms.base_priority, trace.score), (1_000_000, 1_000_000), "clamped to the term's maximum");
    let (mut world, mut dom, inst) = queue(limited(ScoreOverflow::Reject), huge);
    world.advance_tick(1);
    let r = dom.process_epoch(&world, 16).unwrap();
    let why = r.deferred.iter().find(|(i, n, _)| *i == inst && n == "example:quiet").map(|(_, _, w)| w.clone());
    assert_eq!(why.as_deref(), Some("SCORE_OVERFLOW: base_priority 5000000 is outside -1000000..=1000000"));
    assert!(dom.instances[&inst].occurrences.values().all(|o| o.node_id == "example:loud"), "a refused candidate is not selected");
    // A weight that overflows the integer itself is past the range too.
    let (mut world, mut dom, inst) = queue(ScorePolicy { base_priority_weight: i64::MAX, ..limited(ScoreOverflow::Reject) }, 10);
    world.advance_tick(1);
    let r = dom.process_epoch(&world, 16).unwrap();
    assert!(r.deferred.iter().filter(|(i, _, _)| *i == inst).all(|(_, _, w)| w.starts_with("SCORE_OVERFLOW: base_priority")), "{r:?}");
    // A range that the seven terms together could overflow is not a configuration a domain takes.
    let mut cfg = DomainConfig::new("dom:court", "world:court", 1);
    cfg.score = ScorePolicy { term_limit: i64::MAX / 4, ..ScorePolicy::default() };
    assert_eq!(OmenDomain::create_domain(cfg, ContentPack::new("example:empty", "1"), &world.capabilities).err().unwrap().code, nexus::ErrorCode::InvalidSchema);
}

/// OM-04.T2: "Conflicting obligations and outcomes use the configured arbitration policy" (spec 17: "Each
/// obligation shall contain ... priority"; 15.1: "obligation_adjustment"). Two suits with equal hearings and no
/// escalation steps: the obligation's own priority orders their hearings, and the trace records it.
fn by_obligation_priority(indexed: bool, petty: i64, grave: i64) -> (Vec<(String, String)>, OmenDomain, String, String) {
    let suit_with = |id: &str, priority: i64| {
        let mut g = suit(id, 10, 1, 50, false);
        g.obligations.get_mut("example:be_heard").unwrap().escalation.clear();
        g.obligation_priorities.insert("example:be_heard".into(), priority);
        g
    };
    let mut c = Case::new(indexed, suit_with("example:petty", petty), suit_with("example:grave", grave));
    let (selected, _) = c.tick();
    let hearings: Vec<(String, String)> = selected.into_iter().filter(|(_, n)| n == HEARING).collect();
    (hearings, c.dom, c.petty, c.grave)
}

#[test]
fn two_open_obligations_with_different_priorities_and_no_escalation_steps_order_their_developments_by_obligation_priority() {
    // Equal priorities: the petty suit, first in instance order, is heard; the grave one waits for the court.
    let (hearings, _, petty, _) = by_obligation_priority(true, 0, 0);
    assert_eq!(hearings, vec![pair(&petty, HEARING)]);
    for indexed in [true, false] {
        let (hearings, dom, petty, grave) = by_obligation_priority(indexed, 5, 40);
        assert_eq!(hearings, vec![pair(&grave, HEARING)], "the graver obligation's hearing takes the court");
        let occ = dom.instances[&grave].occurrences.values().find(|o| o.node_id == HEARING).unwrap().occurrence_id.clone();
        let trace = dom.explain_selection(&occ).unwrap();
        let terms = |i: &str| trace.ranking.iter().find(|c| c.instance_id == i && c.node_id == HEARING).unwrap().terms;
        assert_eq!((terms(&grave).obligation_adjustment, terms(&petty).obligation_adjustment), (40, 5));
        assert_eq!(terms(&grave).score() - terms(&petty).score(), 35);
        assert_eq!(dom.instances[&grave].obligations.values().next().unwrap().priority, 40, "the record carries its priority");
        let mut world = ReferenceNarrativeWorld::new("world:court");
        world.add_entity("person:p", "person", true);
        let r = dom.explain_candidate(&petty, HEARING, &world).unwrap();
        assert_eq!(r.status, CandidateStatus::Deferred);
    }
    // Loaded from data: an obligation's "priority".
    let g = omen::load::parse_graph_def(
        "example:g",
        &nexus::json::parse(r#"{"nodes": [{"id": "example:n"}], "obligations": [{"id": "example:o", "open_on": "example:n", "priority": 7}]}"#).unwrap(),
    )
    .unwrap();
    assert_eq!(g.obligation_priorities.get("example:o"), Some(&7));
}

/// OM-02.T3: "The trace explains selection and deferral", across a save and a load (spec 23: "Record condition
/// results, assignment alternatives, score components, hard constraint results, reservation outcomes"; 27.1). A
/// run saved after three ticks and restored into another domain continues to the same journal, state and selection
/// traces as the run that was never interrupted, and the traces of the occurrences selected before the save are
/// there after the load.
#[test]
fn the_selection_traces_survive_a_checkpoint_and_a_restored_run_explains_what_the_uninterrupted_one_does() {
    use omen::ScorePolicy;
    let policy = ScorePolicy { recurrence_weight: 0, age_weight: 6, max_age_ticks: 5, ..ScorePolicy::default() };
    let (mut world, mut whole, _) = queue(policy.clone(), 10);
    served(&mut world, &mut whole, 7);

    let (mut world, mut first, _) = queue(policy.clone(), 10);
    served(&mut world, &mut first, 3);
    let saved = first.export_checkpoint();
    let before: Vec<(String, Option<omen::SelectionExplanation>)> =
        first.instances.values().flat_map(|i| i.occurrences.keys()).map(|o| (o.clone(), first.explain_selection(o).cloned())).collect();
    assert_eq!(before.len(), 3);
    assert!(before.iter().all(|(_, t)| t.is_some()));
    let (_, mut second, _) = queue(policy, 10);
    second.restore_checkpoint(&saved).unwrap();
    for (occ, trace) in &before {
        assert_eq!(second.explain_selection(occ), trace.as_ref(), "{occ}: the trace of a selection made before the save");
    }
    served(&mut world, &mut second, 4);
    same(&whole, &second, "a run saved and restored after three ticks");
}

/// Four developments of cost 2 each in every instance of a graph, in priority order, each once.
fn costly(budgets: Vec<omen::NarrativeBudget>, max_per_epoch: usize) -> (ReferenceNarrativeWorld, OmenDomain, Vec<String>) {
    let mut g = GraphDef::new("example:errands", 1);
    for k in 0..4 {
        let mut n = NodeDef::new(&format!("example:e{k}"), "arc", NodeKind::Observe);
        n.priority = 10 - k;
        n.cost = 2;
        n.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
        g.add_node(n);
    }
    g.completion_condition = CondExpr::Lit(TriBool::False);
    let world = ReferenceNarrativeWorld::new("world:court");
    let mut pack = ContentPack::new("example:errands_pack", "1");
    pack.add_graph(g);
    let mut cfg = DomainConfig::new("dom:court", "world:court", 1);
    cfg.max_occurrences_per_epoch = max_per_epoch;
    cfg.budgets = budgets;
    let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    let instances = ["a", "b"].iter().map(|i| dom.instantiate_graph("example:errands", BTreeMap::new(), &format!("start:{i}")).unwrap()).collect();
    (world, dom, instances)
}

fn selected_in(dom: &OmenDomain, inst: &str) -> usize {
    dom.instances[inst].occurrences.len()
}

/// OM-02.T3: "A bounded workload does not exceed the configured occurrence budget" (spec 15.2: "A budget shall
/// define its scope, replenishment tick, capacity, and cost units. Do not replenish a time-based budget on repeated
/// evaluation at the same logical tick"; step 6: "Check shared capacity, exclusion keys, narrative budgets, and
/// reservations"; step 8). An instance-scoped budget of five cost units, replenished every ten ticks: each instance
/// spends four on two developments of cost 2 and the third waits, through a second epoch at the same tick and an
/// epoch later in the same period, until the budget is replenished at tick 10. A domain-scoped budget counted in
/// occurrences is shared by the instances.
#[test]
fn an_instance_scoped_budget_in_cost_units_is_not_replenished_by_a_second_epoch_at_one_tick() {
    use omen::{BudgetScope, BudgetUnit, NarrativeBudget};
    let attention = NarrativeBudget { id: "example:attention".into(), scope: BudgetScope::Instance, capacity: 5, unit: BudgetUnit::Cost, replenish_ticks: 10 };
    let (mut world, mut dom, inst) = costly(vec![attention.clone()], 64);
    world.advance_tick(1);
    let r = dom.process_epoch(&world, 64).unwrap();
    assert_eq!(r.occurrences_selected, 4, "two in each instance: each has its own budget");
    assert!(!r.work_limit_reached, "a spent narrative budget is not the epoch's work limit");
    for i in &inst {
        assert_eq!(selected_in(&dom, i), 2);
        let why: Vec<(&str, &str)> = r.deferred.iter().filter(|(x, _, _)| x == i).map(|(_, n, w)| (n.as_str(), w.as_str())).collect();
        assert_eq!(
            why,
            vec![
                ("example:e0", "REPEAT_EXHAUSTED"),
                ("example:e1", "REPEAT_EXHAUSTED"),
                ("example:e2", "BUDGET_EXHAUSTED: example:attention"),
                ("example:e3", "BUDGET_EXHAUSTED: example:attention")
            ],
            "e2 and e3 wait for the budget"
        );
    }
    let first = dom.instances[&inst[0]].occurrences.values().find(|o| o.node_id == "example:e1").unwrap().occurrence_id.clone();
    let trace = dom.explain_selection(&first).unwrap();
    assert_eq!(trace.budgets, vec![(format!("example:attention|{}", inst[0]), 4, 5)], "the trace says what the selection spent of which budget");
    // A second epoch at the same tick, and one later in the same period: nothing is replenished.
    assert_eq!(dom.process_epoch(&world, 64).unwrap().occurrences_selected, 0);
    world.advance_tick(5);
    assert_eq!(dom.process_epoch(&world, 64).unwrap().occurrences_selected, 0);
    // Saved and restored, the budget is spent as it was.
    let saved = dom.export_checkpoint();
    let (_, mut restored, _) = costly(vec![attention.clone()], 64);
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(restored.process_epoch(&world, 64).unwrap().occurrences_selected, 0);
    // Tick 10 starts the next period: each instance has five again, and its last two developments are selected.
    world.advance_tick(4);
    assert_eq!(world.tick, 10);
    for d in [&mut dom, &mut restored] {
        assert_eq!(d.process_epoch(&world, 64).unwrap().occurrences_selected, 4);
        assert!(inst.iter().all(|i| selected_in(d, i) == 4));
    }
    assert_eq!(dom.state_hash(), restored.state_hash());

    // Three occurrences for the whole domain, never replenished: the two instances share them.
    let shared = NarrativeBudget { id: "example:stage_time".into(), scope: BudgetScope::Domain, capacity: 3, unit: BudgetUnit::Occurrences, replenish_ticks: 0 };
    let (mut world, mut dom, inst) = costly(vec![shared], 64);
    for _ in 0..3 {
        world.advance_tick(50);
        dom.process_epoch(&world, 64).unwrap();
    }
    assert_eq!((selected_in(&dom, &inst[0]), selected_in(&dom, &inst[1])), (2, 1), "three in all, by score then instance");
    // A budget that cannot be met is not a configuration.
    let mut cfg = DomainConfig::new("dom:court", "world:court", 1);
    cfg.budgets = vec![NarrativeBudget { capacity: -1, ..attention }];
    assert_eq!(OmenDomain::create_domain(cfg, ContentPack::new("example:empty", "1"), &world.capabilities).err().unwrap().code, nexus::ErrorCode::InvalidSchema);
}

/// Spec 19.1: "If work remains after a budget limit, preserve a deterministic continuation token. A later call shall
/// resume the unfinished epoch before processing a newer frontier." Spec 20: "If the snapshot expires, restart the
/// uncommitted evaluation at a new frontier and record the restart." Spec 27.1: "Include any continuation token".
#[test]
fn work_the_epoch_limit_left_has_a_continuation_token_that_the_next_call_resumes_or_restarts() {
    let (mut world, mut dom, _) = costly(Vec::new(), 3);
    world.advance_tick(1);
    let r = dom.process_epoch(&world, 64).unwrap();
    assert_eq!(r.occurrences_selected, 3);
    assert!(r.work_limit_reached);
    let token = r.continuation.clone().expect("work remains: a continuation token");
    assert_eq!(dom.continuation(), Some(token.as_str()));
    // The same inputs give the same token.
    let (mut world2, mut dom2, _) = costly(Vec::new(), 3);
    world2.advance_tick(1);
    assert_eq!(dom2.process_epoch(&world2, 64).unwrap().continuation, Some(token.clone()));
    // It is in the checkpoint.
    let saved = dom.export_checkpoint();
    let (_, mut restored, _) = costly(Vec::new(), 3);
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(restored.continuation(), Some(token.as_str()));

    // The next call at the same frontier resumes the unfinished epoch.
    let journal = |d: &OmenDomain, t: &str| d.journal.iter().filter(|e| e.event_type == t).map(|e| e.payload.clone()).collect::<Vec<_>>();
    let r = dom.process_epoch(&world, 64).unwrap();
    assert_eq!(r.occurrences_selected, 3);
    let resumed = journal(&dom, "epoch.resumed");
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].get("token").and_then(Value::as_str), Some(token.as_str()));
    let second = r.continuation.clone().expect("two developments are still left");
    assert_ne!(second, token);
    // At a newer frontier the unfinished evaluation is restarted there, and the restart is recorded with both.
    world.advance_tick(1);
    let r = dom.process_epoch(&world, 64).unwrap();
    assert_eq!(r.occurrences_selected, 2);
    assert!(!r.work_limit_reached);
    assert_eq!((r.continuation.as_deref(), dom.continuation()), (None, None), "nothing is left");
    let restarted = journal(&dom, "epoch.restarted");
    assert_eq!(restarted.len(), 1);
    assert_eq!(restarted[0].get("token").and_then(Value::as_str), Some(second.as_str()));
    assert_eq!((restarted[0].get("from_tick"), restarted[0].get("to_tick")), (Some(&Value::Int(1)), Some(&Value::Int(2))));
    // With no token, a call records neither.
    world.advance_tick(1);
    dom.process_epoch(&world, 64).unwrap();
    assert_eq!((journal(&dom, "epoch.resumed").len(), journal(&dom, "epoch.restarted").len()), (1, 1));
    // The restored domain resumes the same way.
    let r = restored.process_epoch(&world2, 64).unwrap();
    assert_eq!((r.occurrences_selected, journal(&restored, "epoch.resumed").len()), (3, 1));
}

#[test]
fn om_r03_t1_epoch_restarted_records_explicit_reason_and_no_duplicates() {
    let (mut world, mut dom, inst) = costly(Vec::new(), 2);
    world.advance_tick(1);
    let r1 = dom.process_epoch(&world, 64).unwrap();
    assert_eq!(r1.occurrences_selected, 2);
    assert!(r1.continuation.is_some());

    // Advance frontier on ReferenceNarrativeWorld (which does not serve historical snapshots -> UNSUPPORTED).
    world.advance_tick(1);
    let r2 = dom.process_epoch(&world, 2).unwrap();
    assert_eq!(r2.occurrences_selected, 2);
    let restarted: Vec<&Value> = dom.journal.iter().filter(|e| e.event_type == "epoch.restarted").map(|e| &e.payload).collect();
    assert_eq!(restarted.len(), 1);
    assert_eq!(restarted[0].get("reason").and_then(Value::as_str), Some("UNSUPPORTED"), "restart must record explicit reason: {:?}", restarted[0]);

    // Finish remaining work and confirm zero duplicate occurrences of any node.
    world.advance_tick(1);
    dom.process_epoch(&world, 64).unwrap();
    let occs: Vec<(&str, &str)> = inst
        .iter()
        .flat_map(|iid| dom.instances[iid].occurrences.values().map(move |o| (iid.as_str(), o.node_id.as_str())))
        .collect();
    let unique: std::collections::BTreeSet<(&str, &str)> = occs.iter().copied().collect();
    assert_eq!(occs.len(), unique.len(), "no duplicate occurrences across restarts: {occs:?}");
    dom.check_invariants().unwrap();
}
