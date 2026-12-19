//! OM-03.T3: indexed event routing and dirty evaluation against the full scan (spec 9.3, 28; AT-06), and the
//! section 28 routing workload against its budget (GEN-08; `audit/ba-car-001/BUDGETS.md`, "OM-03.T3").
//!
//! `DomainConfig::indexed_routing` chooses the path: the index (the default), or the reference full scan, which
//! puts every event to every instance and evaluates every node of every running instance in every round. The first
//! test drives both with one randomized stream of world events, world changes and host inputs and asks for the same
//! epoch results, the same journal, the same outbox and the same state hash after every epoch. The second is the
//! release measurement: `cargo test --release --test routing_perf -- --ignored --nocapture`.

use nexus::Value;
use omen::{
    CondExpr, ConstraintDef, ContentPack, DomainConfig, EdgeDef, EdgeKind, EscalationStep, EventScope, GraphDef, GraphTrigger, InstanceStatus,
    NarrativeEffect, NodeDef, NodeKind, ObligationDef, ObligationStatus, OmenDomain, OutcomeDef, ReferenceNarrativeWorld, RepeatPolicy, RepeatScope, RoleDef,
    RoleMode, TriBool,
};
use std::collections::BTreeMap;
use std::time::Instant;

// ------------------------------------------------------------------------------------------------ the randomized fixture

/// A fixed linear congruential generator: the same stream on every run and every machine.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % bound
    }
}

fn outcome(id: &str, when: CondExpr, order: i64, effects: Vec<NarrativeEffect>) -> OutcomeDef {
    OutcomeDef { id: id.into(), when, order: Some(order), effects }
}

fn matched(event_type: &str, scope: EventScope, role: Option<&str>, payload: &[(&str, &str)]) -> CondExpr {
    CondExpr::EventMatched {
        event_type: event_type.into(),
        scope,
        role_id: role.map(str::to_string),
        payload_equals: payload.iter().map(|(k, v)| (k.into(), Value::from(*v))).collect(),
        consume: None,
    }
}

fn assertion(proposition: &str) -> NarrativeEffect {
    NarrativeEffect::EstablishAssertion { proposition: proposition.into(), perspective: "narrator".into() }
}

/// Conditions in all three scopes on one instance, a role nothing can rebind (routed by its entity), a dependency
/// edge and a condition on the instance's own state.
fn scoped() -> GraphDef {
    let mut g = GraphDef::new("example:scoped", 1);
    let mut subject = RoleDef::dynamic("example:subject", "person");
    subject.mode = RoleMode::Context("subject".into());
    subject.require_available = false;
    subject.replacement_allowed = false;
    g.add_role(subject);

    let mut about_instance = NodeDef::new("example:about_instance", "arc", NodeKind::Observe);
    about_instance.eligibility = matched("example:ping", EventScope::Instance, None, &[]);
    about_instance.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(about_instance);

    let mut about_role = NodeDef::new("example:about_role", "arc", NodeKind::Observe);
    about_role.roles = vec!["example:subject".into()];
    about_role.eligibility = matched("example:report", EventScope::Role, Some("example:subject"), &[("tag", "match")]);
    about_role.priority = 30;
    about_role.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![assertion("example:reported")])];
    g.add_node(about_role);

    let mut anywhere = NodeDef::new("example:anywhere", "arc", NodeKind::Observe);
    anywhere.eligibility = CondExpr::EventOccurred { event_type: "example:alarm".into() };
    anywhere.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![NarrativeEffect::SetGate { gate_id: "example:alarmed".into() }])];
    g.add_node(anywhere);

    let mut after = NodeDef::new("example:after", "arc", NodeKind::Narrative);
    after.eligibility = CondExpr::All(vec![CondExpr::HasAssertion { proposition: "example:reported".into() }, CondExpr::GateActive { gate_id: "example:alarmed".into() }]);
    after.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(after);
    // A role nothing can rebind whose entity must be available: the world alone says when that changes.
    let mut watcher = RoleDef::dynamic("example:watcher", "person");
    watcher.mode = RoleMode::Context("subject".into());
    watcher.replacement_allowed = false;
    g.add_role(watcher);
    let mut watched = NodeDef::new("example:watched", "arc", NodeKind::Observe);
    watched.roles = vec!["example:watcher".into()];
    watched.eligibility = matched("example:report", EventScope::Role, Some("example:watcher"), &[("tag", "other")]);
    watched.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(watched);

    g.add_edge(EdgeDef { id: "example:instance_first".into(), source_node: "example:about_instance".into(), target_node: "example:after".into(), source_outcome: Some("ok".into()), kind: EdgeKind::Requires, instance_scope: omen::EdgeScope::Instance, correlation: None, token: None, urgency_delta: 0, obligation_status: None });

    g.completion_condition = CondExpr::NodeOutcomeIs { node_id: "example:after".into(), outcome_id: "ok".into() };
    g
}

/// A role a host may give to another entity: an event about whoever holds it now counts, whenever it arrived. The
/// node repeats once per holder. Beside it, a node held back by its cooldown and a constraint an event lifts.
fn rebound() -> GraphDef {
    let mut g = GraphDef::new("example:rebound", 1);
    let mut witness = RoleDef::dynamic("example:witness", "person");
    witness.mode = RoleMode::Context("subject".into());
    witness.require_available = false;
    g.add_role(witness);
    let mut heard = NodeDef::new("example:heard", "arc", NodeKind::Observe);
    heard.roles = vec!["example:witness".into()];
    heard.eligibility = matched("example:report", EventScope::Role, Some("example:witness"), &[]);
    heard.repeat = RepeatPolicy { scope: RepeatScope::Binding { roles: vec!["example:witness".into()] }, max_count: 1, cooldown_ticks: 0, count_on_select: true };
    heard.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(heard);

    // A node only its cooldown holds back: nothing but the clock says when it may be selected again.
    let mut pulse = NodeDef::new("example:pulse", "arc", NodeKind::Observe);
    pulse.eligibility = matched("example:ping", EventScope::Instance, None, &[]);
    pulse.repeat = RepeatPolicy { scope: RepeatScope::Instance, max_count: 4, cooldown_ticks: 3, count_on_select: true };
    pulse.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(pulse);

    // A hard constraint on the whole graph that an event lifts: every node is blocked until the first incident.
    g.add_constraint(ConstraintDef {
        id: "example:not_before_an_incident".into(),
        target_node: None,
        condition: CondExpr::Not(Box::new(CondExpr::EventOccurred { event_type: "example:incident".into() })),
        hard: true,
        soft_penalty: 0,
        reason_code: "NOT_YET".into(),
        ..ConstraintDef::default()
    });
    g.completion_condition = CondExpr::Lit(TriBool::False);
    g
}

/// Developments that compete for one exclusion key across instances, a host task that holds it, an occurrence
/// that times out holding it, and an obligation with escalation steps that the instance resolves on.
fn contest() -> GraphDef {
    let mut g = GraphDef::new("example:contest", 1);
    let mut open = NodeDef::new("example:open", "arc", NodeKind::Narrative);
    open.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(open);

    let mut claim = NodeDef::new("example:claim", "arc", NodeKind::HostTask);
    claim.eligibility = CondExpr::All(vec![
        matched("example:ping", EventScope::Instance, None, &[]),
        CondExpr::ObligationIs { obligation_def_id: "example:debt".into(), status: ObligationStatus::Open },
    ]);
    claim.exclusion_keys = vec!["slot:shared".into()];
    claim.start_effects = vec![NarrativeEffect::RequestHostTask { task_type: "example:settle".into(), parameters: Value::map([]) }];
    claim.repeat = RepeatPolicy { scope: RepeatScope::Instance, max_count: 3, cooldown_ticks: 0, count_on_select: true };
    claim.outcomes = vec![
        outcome("paid", CondExpr::RequestResultIs { expected: "completed".into() }, 1, vec![NarrativeEffect::DisposeObligation { obligation_def_id: "example:debt".into(), disposition: "paid".into(), terminal_status: ObligationStatus::Fulfilled }]),
        outcome("refused", CondExpr::RequestResultIs { expected: "failed".into() }, 2, vec![]),
    ];
    g.add_node(claim);

    let mut stall = NodeDef::new("example:stall", "arc", NodeKind::HostTask);
    stall.eligibility = CondExpr::EventOccurred { event_type: "example:alarm".into() };
    stall.exclusion_keys = vec!["slot:shared".into()];
    stall.priority = 5;
    stall.timeout_ticks = Some(2);
    stall.start_effects = vec![NarrativeEffect::RequestHostTask { task_type: "example:wait".into(), parameters: Value::map([]) }];
    stall.outcomes = vec![outcome("ok", CondExpr::RequestResultIs { expected: "completed".into() }, 1, vec![])];
    g.add_node(stall);

    let mut fallback = NodeDef::new("example:fallback", "arc", NodeKind::Narrative);
    fallback.eligibility = CondExpr::All(vec![
        CondExpr::GateActive { gate_id: "example:late".into() },
        CondExpr::ObligationIs { obligation_def_id: "example:debt".into(), status: ObligationStatus::Open },
    ]);
    fallback.outcomes = vec![outcome("lapsed", CondExpr::Lit(TriBool::True), 1, vec![NarrativeEffect::DisposeObligation { obligation_def_id: "example:debt".into(), disposition: "lapsed".into(), terminal_status: ObligationStatus::Broken }])];
    g.add_node(fallback);

    g.add_obligation(ObligationDef {
        id: "example:debt".into(),
        open_on: "example:open".into(),
        permitted_dispositions: vec!["paid".into(), "lapsed".into()],
        deadline_ticks: 9,
        escalation: vec![
            EscalationStep { id: "press".into(), after_ticks: 2, urgency_delta: 7, target_node: Some("example:claim".into()), activate_gate: None },
            EscalationStep { id: "late".into(), after_ticks: 6, urgency_delta: 0, target_node: None, activate_gate: Some("example:late".into()) },
        ],
        closure_required: true,
    });
    g
}

/// Conditions the world and the clock answer, a role that is a choice, a cooldown, and constraints: what the index
/// cannot know has changed and must evaluate in every round, as the full scan does.
fn volatile() -> GraphDef {
    let mut g = GraphDef::new("example:volatile", 1);
    g.add_role(RoleDef::dynamic("example:anyone", "person"));
    let mut present = NodeDef::new("example:present", "arc", NodeKind::Observe);
    present.roles = vec!["example:anyone".into()];
    present.eligibility = CondExpr::All(vec![CondExpr::EntityAvailable { role: "example:anyone".into() }, CondExpr::EventWithin { event_type: "example:alarm".into(), ticks: 1 }]);
    present.repeat = RepeatPolicy { scope: RepeatScope::Instance, max_count: 3, cooldown_ticks: 2, count_on_select: true };
    present.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![assertion("example:was_present")])];
    g.add_node(present);

    let mut flagged = NodeDef::new("example:flagged", "arc", NodeKind::Narrative);
    flagged.eligibility = CondExpr::All(vec![CondExpr::WorldFactEquals { key: "example:flag".into(), value: Value::Bool(true) }, CondExpr::TickAtLeast(5)]);
    flagged.priority = 40;
    flagged.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(flagged);

    let mut quiet = NodeDef::new("example:quiet", "arc", NodeKind::Observe);
    quiet.eligibility = matched("example:ping", EventScope::Global, None, &[("tag", "match")]);
    quiet.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(quiet);

    g.add_constraint(ConstraintDef { id: "example:alarm_costs".into(), target_node: None, condition: CondExpr::EventOccurred { event_type: "example:alarm".into() }, hard: false, soft_penalty: 3, reason_code: "ALARM".into(), ..ConstraintDef::default() });
    g.add_constraint(ConstraintDef { id: "example:not_after_presence".into(), target_node: Some("example:quiet".into()), condition: CondExpr::HasAssertion { proposition: "example:was_present".into() }, hard: true, soft_penalty: 0, reason_code: "PRESENCE_FORBIDS".into(), ..ConstraintDef::default() });
    // A consuming condition that takes each ping about the instance once, at most one every twenty-fifth tick: the pings
    // it has still to take pile up, and those of one kind are left in the world's journal and read back from it
    // (spec 28: "paged journal storage"). Both paths must count and read back the same ones.
    let mut tally = NodeDef::new("example:tally", "arc", NodeKind::Observe);
    tally.repeat = RepeatPolicy { max_count: 1_000, cooldown_ticks: 25, ..RepeatPolicy::default() };
    tally.eligibility = CondExpr::EventMatched {
        event_type: "example:ping".into(),
        scope: EventScope::Instance,
        role_id: None,
        payload_equals: BTreeMap::from([("tag".into(), Value::from("match"))]),
        consume: Some("example:tallied".into()),
    };
    tally.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(tally);

    g.completion_condition = CondExpr::Lit(TriBool::False);
    g
}

/// A template the domain starts itself from a world event, with the event's subject as its context.
fn triggered() -> GraphDef {
    let mut g = GraphDef::new("example:triggered", 1);
    g.activation_triggers.push(GraphTrigger {
        id: "example:on_incident".into(),
        event_type: Some("example:incident".into()),
        condition: None,
        context_map: BTreeMap::from([("subject".to_string(), "$subject".to_string())]),
        max_instances: Some(2),
        cooldown_ticks: 3,
        dedup_key: vec!["subject".into()],
        priority: 0,
    });
    let mut followed = NodeDef::new("example:followed", "arc", NodeKind::Observe);
    followed.eligibility = matched("example:ping", EventScope::Instance, None, &[]);
    followed.outcomes = vec![outcome("ok", CondExpr::Lit(TriBool::True), 1, vec![])];
    g.add_node(followed);
    g.completion_condition = CondExpr::NodeOutcomeIs { node_id: "example:followed".into(), outcome_id: "ok".into() };
    g
}

fn randomized_pack() -> ContentPack {
    let mut pack = ContentPack::new("example:routing", "1");
    for g in [scoped(), rebound(), contest(), volatile(), triggered()] {
        pack.add_graph(g);
    }
    pack
}

const PEOPLE: u64 = 12;
const TEMPLATES: [&str; 4] = ["example:scoped", "example:rebound", "example:contest", "example:volatile"];

fn person(n: u64) -> String {
    format!("person:{n}")
}

/// What an epoch examined, summed over a run (spec 28: "evaluated predicate count").
#[derive(Clone, Copy, Debug, Default)]
struct Work {
    nodes: usize,
    predicates: usize,
    routing: usize,
}

impl Work {
    fn add(&mut self, w: Work) {
        self.nodes += w.nodes;
        self.predicates += w.predicates;
        self.routing += w.routing;
    }
}

// shim:begin -- the two calls that exist only since the index. The baseline measurement at 6569dec runs a copy of
// this file with this block replaced by no-ops (BUDGETS.md, "OM-03.T3").
fn set_path(cfg: &mut DomainConfig, indexed: bool) {
    cfg.indexed_routing = indexed;
}

fn work_of(dom: &OmenDomain) -> Work {
    let w = dom.last_epoch_work();
    Work { nodes: w.nodes_evaluated, predicates: w.predicates_evaluated, routing: w.routing_checks }
}
// shim:end

/// The same input to every domain: the same answer, error or not.
fn submit(doms: &mut [OmenDomain], command_id: &str, input_type: &str, payload: Value) {
    let answers: Vec<_> = doms.iter_mut().map(|d| d.submit_input(command_id, input_type, None, payload.clone()).map_err(|e| (e.code, e.message))).collect();
    for a in &answers[1..] {
        assert_eq!(a, &answers[0], "{command_id} {input_type}");
    }
}

/// One epoch on every domain: the same result, the same state hash, the same journal length.
fn epoch(doms: &mut [OmenDomain], world: &ReferenceNarrativeWorld, budget: usize, work: &mut [Work], at: &str) -> usize {
    let results: Vec<_> = doms.iter_mut().map(|d| d.process_epoch(world, budget).unwrap()).collect();
    for (i, d) in doms.iter().enumerate() {
        work[i].add(work_of(d));
        assert_eq!(results[i], results[0], "{at}: the same epoch result, the deferred candidates and their reasons with it");
        assert_eq!(d.state_hash(), doms[0].state_hash(), "{at}: the same state hash");
        assert_eq!(d.journal.len(), doms[0].journal.len(), "{at}");
    }
    results[0].occurrences_selected
}

/// Drives one domain for each path in `paths` (true: the index; false: the full scan) with one randomized stream of
/// world events, world changes and host inputs, an epoch a tick, and compares them after every epoch. Returns the
/// domains, what each examined, and the number of selections.
fn drive(paths: &[bool]) -> (Vec<OmenDomain>, Vec<Work>, usize) {
    let mut world = ReferenceNarrativeWorld::new("world:equiv");
    for n in 0..PEOPLE {
        world.add_entity(&person(n), "person", true);
    }
    let cfgs: Vec<DomainConfig> = paths
        .iter()
        .map(|indexed| {
            let mut cfg = DomainConfig::new("dom:equiv", "world:equiv", 7);
            set_path(&mut cfg, *indexed);
            cfg
        })
        .collect();
    let mut doms: Vec<OmenDomain> = cfgs.iter().map(|cfg| OmenDomain::create_domain(cfg.clone(), randomized_pack(), &world.capabilities).unwrap()).collect();
    let mut work = vec![Work::default(); paths.len()];

    let mut rng = Lcg(0x5EED_CAFE_1234_5678);
    let mut command = 0u64;
    let mut next_command = || {
        command += 1;
        format!("cmd:{command}")
    };
    for i in 0..16u64 {
        let payload = Value::map([("graph_id", TEMPLATES[(i % 4) as usize].into()), ("context", Value::map([("subject", person(i % PEOPLE).as_str().into())]))]);
        submit(&mut doms, &next_command(), "core:instantiate_graph", payload);
    }

    let mut selected = 0usize;
    // Instance -> how many occurrences it had when it was suspended; and the instances resumed.
    let mut suspended_at: BTreeMap<String, usize> = BTreeMap::new();
    let mut resumed: Vec<(String, usize)> = Vec::new();
    for tick in 1..=60 {
        world.advance_tick(1);
        // The world's events of this tick: about someone, by someone, with a tag, or about nobody; one type no graph names.
        for _ in 0..rng.next(14) {
            let who = person(rng.next(PEOPLE));
            let tag = if rng.next(2) == 0 { "match" } else { "other" };
            match rng.next(8) {
                0 | 1 => world.emit_event_with("example:ping", None, vec![who], Value::map([("tag", tag.into())])),
                2 | 3 => world.emit_event_with("example:report", Some(&who), vec![], Value::map([("tag", tag.into())])),
                4 => world.emit_event_with("example:report", None, vec![], Value::map([("target", who.as_str().into()), ("tag", tag.into())])),
                5 => world.emit_event_with("example:alarm", None, vec![], Value::map([])),
                6 => world.emit_event_with("example:incident", None, vec![who], Value::map([])),
                _ => world.emit_event_with("example:noise", Some(&who), vec![], Value::map([])),
            };
        }
        // An event about an instance by its own id.
        let ids: Vec<String> = doms[0].instances.keys().cloned().collect();
        let one = |rng: &mut Lcg| ids[rng.next(ids.len() as u64) as usize].clone();
        if rng.next(5) == 0 {
            world.emit_event_with("example:ping", None, vec![one(&mut rng)], Value::map([("tag", "other".into())]));
        }
        // What the world alone knows.
        if rng.next(3) == 0 {
            world.set_available(&person(rng.next(PEOPLE)), rng.next(3) != 0);
        }
        if rng.next(4) == 0 {
            world.set_fact("example:flag", Value::Bool(rng.next(2) == 0));
        }
        // The host: answers to its tasks, a suspension or a resumption, a role given to someone else, a new instance.
        let pending = doms[0].read_pending_requests(Some("host"));
        for d in &doms[1..] {
            assert_eq!(pending, d.read_pending_requests(Some("host")), "tick {tick}: the same requests are open");
        }
        for request in pending.iter().filter(|r| r.action_type == "example:settle") {
            let status = match rng.next(6) {
                0 | 1 => "completed",
                2 => "failed",
                _ => continue,
            };
            submit(&mut doms, &next_command(), "core:record_task_result", Value::map([("request_id", request.request_id.as_str().into()), ("status", status.into())]));
        }
        // A suspension of an instance that is running, a resumption of one that is suspended, and now and then
        // either of any instance, which is mostly refused.
        if rng.next(4) == 0 {
            let with_status = |status: InstanceStatus| ids.iter().filter(|id| doms[0].instances[*id].status == status).cloned().collect::<Vec<String>>();
            let suspend = suspended_at.len() < 2 || rng.next(3) == 0;
            let (input, among) = if suspend { ("core:suspend_instance", with_status(InstanceStatus::Running)) } else { ("core:resume_instance", with_status(InstanceStatus::Suspended)) };
            let instance = if among.is_empty() || rng.next(5) == 0 { one(&mut rng) } else { among[rng.next(among.len() as u64) as usize].clone() };
            let (was, selections_before) = (doms[0].instances[&instance].status, doms[0].instances[&instance].occurrences.len());
            submit(&mut doms, &next_command(), input, Value::map([("instance_id", instance.as_str().into())]));
            match (was, doms[0].instances[&instance].status) {
                (InstanceStatus::Running, InstanceStatus::Suspended) => {
                    suspended_at.insert(instance, selections_before);
                }
                (InstanceStatus::Suspended, InstanceStatus::Running) => {
                    assert_eq!(suspended_at.remove(&instance), Some(selections_before), "tick {tick}: nothing was selected in {instance} while it was suspended");
                    resumed.push((instance, selections_before));
                }
                _ => {}
            }
        }
        if rng.next(3) == 0 {
            // Mostly an instance that has the role; now and then one that has not, which is refused.
            let with_role: Vec<&String> = ids.iter().filter(|id| doms[0].instances[*id].graph_id == "example:rebound").collect();
            let instance = if rng.next(4) == 0 { one(&mut rng) } else { with_role[rng.next(with_role.len() as u64) as usize].clone() };
            let payload = Value::map([("instance_id", instance.as_str().into()), ("role_id", "example:witness".into()), ("entity_id", person(rng.next(PEOPLE)).as_str().into()), ("cause", "host".into())]);
            submit(&mut doms, &next_command(), "core:replace_binding", payload);
        }
        if rng.next(5) == 0 {
            let payload = Value::map([("graph_id", TEMPLATES[rng.next(4) as usize].into()), ("context", Value::map([("subject", person(rng.next(PEOPLE)).as_str().into())]))]);
            submit(&mut doms, &next_command(), "core:instantiate_graph", payload);
        }

        // The epoch, under a budget that is sometimes nothing and sometimes short.
        let budget = [64, 64, 64, 2, 1, 0][rng.next(6) as usize];
        selected += epoch(&mut doms, &world, budget, &mut work, &format!("tick {tick}"));
        // A second epoch at the same frontier now and then: nothing new to read.
        if rng.next(4) == 0 {
            selected += epoch(&mut doms, &world, 64, &mut work, &format!("tick {tick}, again at the same frontier"));
        }
        // The index is derived: a domain restored from a checkpoint builds it again and goes on as the others do.
        if tick == 20 || tick == 41 {
            let checkpoint = doms[0].export_checkpoint();
            let mut restored = OmenDomain::create_domain(cfgs[0].clone(), randomized_pack(), &world.capabilities).unwrap();
            restored.restore_checkpoint(&checkpoint).unwrap();
            assert_eq!(restored.state_hash(), doms[0].state_hash());
            doms[0] = restored;
        }
    }
    // Instances were suspended and resumed, and one that was resumed went on to a selection.
    for (instance, selections) in &suspended_at {
        assert_eq!(doms[0].instances[instance].occurrences.len(), *selections, "nothing was selected in {instance} while it was suspended");
    }
    assert!(suspended_at.len() + resumed.len() >= 6 && resumed.len() >= 3, "{} still suspended, {} resumed", suspended_at.len(), resumed.len());
    assert!(resumed.iter().any(|(instance, selections)| doms[0].instances[instance].occurrences.len() > *selections), "no resumed instance went on to a selection");
    (doms, work, selected)
}

/// A digest of a narrative journal: the same journal, the same digest, on any revision of the engine.
fn journal_digest(dom: &OmenDomain) -> String {
    nexus::json::hash(&Value::List(dom.journal.iter().map(|e| e.to_value()).collect()))
}

/// OM-03.T3, AT-06: "Indexed and full evaluations give identical results." One randomized stream, two domains.
#[test]
fn indexed_routing_and_the_full_scan_give_the_same_selections_and_state_hash_on_a_randomized_fixture() {
    let (doms, work, selected) = drive(&[true, false]);
    let (indexed, full) = (&doms[0], &doms[1]);
    assert_eq!(indexed.journal, full.journal, "the same narrative journal, event for event");
    assert_eq!(indexed.outbox, full.outbox, "the same requests");
    assert_eq!(indexed.reservations, full.reservations);
    assert_eq!(indexed.instances, full.instances, "every instance record, the events it kept with it");
    indexed.check_invariants().unwrap();
    println!("randomized fixture: {selected} selections, {} journal events, journal digest {}", full.journal.len(), journal_digest(full));

    // The fixture did what it is for: instances started by a trigger, resolved, suspended; nodes selected,
    // expired, escalated and left unselected for more than one kind of reason.
    let journal_has = |event_type: &str| full.journal.iter().any(|e| e.event_type == event_type);
    for event_type in ["node.selected", "node.resolved", "node.expired", "obligation.escalated", "graph.resolved"] {
        assert!(journal_has(event_type), "the run has no {event_type}");
    }
    assert!(selected > 40, "{selected} selections");
    assert!(full.instances.values().any(|i| i.graph_id == "example:triggered"), "a trigger started an instance");
    assert!(full.instances.values().any(|i| i.status == InstanceStatus::Resolved));
    assert!(full.instances.values().any(|i| i.bindings.get("example:witness").map_or(false, |b| !b.replacement_history.is_empty())), "a role was given to someone else");
    let selections_of = |node: &str| full.instances.values().flat_map(|i| i.occurrences.values()).filter(|o| o.node_id == node).count();
    for node in ["example:about_instance", "example:about_role", "example:anywhere", "example:after", "example:watched", "example:heard", "example:pulse", "example:claim", "example:stall", "example:fallback", "example:present", "example:flagged", "example:quiet", "example:followed"] {
        assert!(selections_of(node) > 0, "{node} was never selected");
    }
    assert!(full.instances.values().any(|i| i.occurrences.values().filter(|o| o.node_id == "example:heard").count() > 1), "a witness role heard of more than one holder");
    assert!(full.instances.values().any(|i| i.occurrences.values().filter(|o| o.node_id == "example:pulse").count() > 1), "a cooldown ran out and the node was selected again");
    // Pings of one kind were left in the world's journal, counted, and read back from it to be taken: a run is still
    // waiting at the end, and an instance holds more than one record of one kind, which only a ping read back to be
    // taken adds.
    assert!(full.instances.values().any(|i| i.paged_events.values().any(|r| r.count > 1)), "no run of pings was left in the world's journal");
    let read_back = full.instances.values().any(|i| {
        let pings: Vec<_> = i.matched_events.iter().filter(|m| m.event_type == "example:ping" && m.payload.get("tag") == Some(&Value::from("match"))).map(|m| (&m.actor_id, &m.subject_ids)).collect();
        pings.iter().enumerate().any(|(n, p)| pings[..n].contains(p))
    });
    assert!(read_back, "no ping was read back from the world's journal");
    assert!(selections_of("example:tally") > 1, "a consuming condition took more than one ping: {} tallies", selections_of("example:tally"));

    // Spec 28: "Verify that indexed evaluation reduces unnecessary evaluations relative to a full scan".
    let (iw, fw) = (work[0], work[1]);
    assert!(iw.nodes < fw.nodes, "nodes evaluated: indexed {} against full {}", iw.nodes, fw.nodes);
    assert!(iw.predicates < fw.predicates, "predicates evaluated: indexed {} against full {}", iw.predicates, fw.predicates);
    assert!(iw.routing < fw.routing, "events put to instances: indexed {} against full {}", iw.routing, fw.routing);
}

// ------------------------------------------------------------------------------------------- the section 28 workload

const INSTANCES: usize = 100;
const NODES_PER_INSTANCE: usize = 10;
const EVENTS_PER_TICK: usize = 100;

/// Spec 28: "evaluate 1,000 simple nodes across 100 graph instances with 100 changed dependencies per tick". Ten
/// templates of ten nodes; each node waits for one event type about its own instance's subject, in the phase
/// `ready`. A hundred instances, each about its own entity.
fn workload_pack() -> ContentPack {
    let mut pack = ContentPack::new("example:workload", "1");
    for template in 0..10 {
        let mut g = GraphDef::new(&format!("example:watch_{template}"), 1);
        for k in 0..NODES_PER_INSTANCE {
            let mut n = NodeDef::new(&format!("example:n{k}"), "arc", NodeKind::Observe);
            n.eligibility = matched(&format!("example:signal_{k}"), EventScope::Instance, None, &[("phase", "ready")]);
            n.outcomes = vec![outcome("done", CondExpr::Lit(TriBool::True), 1, vec![])];
            g.add_node(n);
        }
        g.completion_condition = CondExpr::Lit(TriBool::False);
        pack.add_graph(g);
    }
    pack
}

/// The section 28 workload with, in every template, one more node that a consuming condition wakes for each signal
/// of the first kind about the instance's subject (a tenth of the hundred events a tick), and that a hard constraint
/// keeps from ever being selected (addendum 01 section 12.3: "a consuming condition that is never selected again").
fn held_back_pack() -> ContentPack {
    let mut pack = workload_pack();
    for g in pack.graphs.values_mut() {
        let mut held = NodeDef::new("example:held", "arc", NodeKind::Observe);
        held.repeat = RepeatPolicy { max_count: u32::MAX, ..held.repeat.clone() };
        held.eligibility = CondExpr::EventMatched {
            event_type: "example:signal_0".into(),
            scope: EventScope::Instance,
            role_id: None,
            payload_equals: BTreeMap::new(),
            consume: Some("example:held".into()),
        };
        held.outcomes = vec![outcome("done", CondExpr::Lit(TriBool::True), 1, vec![])];
        g.add_node(held);
        g.add_constraint(ConstraintDef {
            id: "example:never".into(),
            target_node: Some("example:held".into()),
            condition: CondExpr::Lit(TriBool::True),
            hard: true,
            soft_penalty: 0,
            reason_code: "EXAMPLE_NEVER".into(),
            ..ConstraintDef::default()
        });
    }
    pack
}

struct Run {
    latencies_us: Vec<u64>,
    /// `(tick, bytes)`: the size of the domain's encoded canonical state after the epochs of the ticks asked for.
    state_bytes: Vec<(usize, usize)>,
    selected: usize,
    work: Work,
    journal_len: usize,
    state_hash: String,
    total_ms: f64,
}

impl Run {
    fn percentile(&self, p: usize) -> u64 {
        let mut sorted = self.latencies_us.clone();
        sorted.sort_unstable();
        sorted[(sorted.len() * p / 100).min(sorted.len() - 1)]
    }
}

/// The workload: every tick a hundred dependencies change (an event about one instance's subject for one of its
/// nodes; one in a hundred is the phase the node waits for), then one epoch. The world keeps only the tick's own
/// events, so the epoch's time is the domain's and not the reference world's scan of its whole journal.
fn run_workload(indexed: bool, ticks: usize) -> Run {
    run_workload_sampled(indexed, ticks, &[])
}

/// The workload, with the size of the domain's state taken after the epochs of the ticks in `samples`.
fn run_workload_sampled(indexed: bool, ticks: usize, samples: &[usize]) -> Run {
    run_pack_sampled(workload_pack(), indexed, ticks, samples)
}

/// The workload's world and events driving the templates of `pack`.
fn run_pack_sampled(pack: ContentPack, indexed: bool, ticks: usize, samples: &[usize]) -> Run {
    let mut world = ReferenceNarrativeWorld::new("world:workload");
    for i in 0..INSTANCES {
        world.add_entity(&format!("ent:{i}"), "thing", true);
    }
    let mut cfg = DomainConfig::new("dom:workload", "world:workload", 1);
    set_path(&mut cfg, indexed);
    let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    for i in 0..INSTANCES {
        dom.instantiate_graph(&format!("example:watch_{}", i % 10), BTreeMap::from([("subject".into(), Value::from(format!("ent:{i}")))]), &format!("start:{i}")).unwrap();
    }
    let mut rng = Lcg(28);
    let mut run = Run { latencies_us: Vec::with_capacity(ticks), state_bytes: Vec::new(), selected: 0, work: Work::default(), journal_len: 0, state_hash: String::new(), total_ms: 0.0 };
    let started = Instant::now();
    for _ in 0..ticks {
        world.advance_tick(1);
        world.events.clear();
        for _ in 0..EVENTS_PER_TICK {
            let (i, k) = (rng.next(INSTANCES as u64), rng.next(NODES_PER_INSTANCE as u64));
            let phase = if rng.next(100) == 0 { "ready" } else { "pending" };
            world.emit_event_with(&format!("example:signal_{k}"), None, vec![format!("ent:{i}")], Value::map([("phase", phase.into())]));
        }
        let t0 = Instant::now();
        let r = dom.process_epoch(&world, 64).unwrap();
        run.latencies_us.push(t0.elapsed().as_micros() as u64);
        assert_eq!(r.events_processed, EVENTS_PER_TICK);
        run.selected += r.occurrences_selected;
        run.work.add(work_of(&dom));
        if samples.contains(&run.latencies_us.len()) {
            run.state_bytes.push((run.latencies_us.len(), nexus::json::encode(&dom.canonical_state()).len()));
        }
    }
    run.total_ms = started.elapsed().as_secs_f64() * 1000.0;
    run.journal_len = dom.journal.len();
    run.state_hash = dom.state_hash();
    run
}

/// The peak working set of this process in bytes, where the platform tells (Windows).
#[cfg(windows)]
fn peak_working_set_bytes() -> Option<u64> {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(process: *mut core::ffi::c_void, counters: *mut Counters, cb: u32) -> i32;
    }
    let mut c = Counters {
        cb: std::mem::size_of::<Counters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (ok != 0).then_some(c.peak_working_set_size as u64)
}

#[cfg(not(windows))]
fn peak_working_set_bytes() -> Option<u64> {
    None
}

/// The budgets of `audit/ba-car-001/BUDGETS.md`, "OM-03.T3": 1.5 times the measured indexed run (release, the
/// machine named there: median 1,785 us, 95th percentile 2,633 us, peak working set 376,983,552 bytes). The
/// specification gives no number (spec 28: "Set release thresholds in the benchmark manifest").
const BUDGET_MEDIAN_US: u64 = 2_678;
const BUDGET_P95_US: u64 = 3_950;
const BUDGET_PEAK_WORKING_SET_BYTES: u64 = 565_475_328;

/// OM-03.T3, the budget half: the section 28 workload in full on the indexed path, and the same workload on the full
/// scan for the equality and the reduction. Release only: `cargo test --release --test routing_perf -- --ignored
/// --nocapture`.
#[test]
#[ignore = "the release measurement of BUDGETS.md OM-03.T3; run with --release -- --ignored"]
fn the_section_28_routing_workload_meets_its_budget() {
    let ticks = 1000;
    let indexed = run_workload(true, ticks);
    let peak = peak_working_set_bytes();
    let full = run_workload(false, ticks);
    for (name, r) in [("indexed", &indexed), ("full scan", &full)] {
        println!(
            "{name}: {INSTANCES} instances, {} nodes, {EVENTS_PER_TICK} events a tick, {ticks} ticks: total {:.1} ms; epoch median {} us, p95 {} us, worst {} us; selected {}; nodes evaluated {}; predicates evaluated {}; events put to instances {}; journal {} events",
            INSTANCES * NODES_PER_INSTANCE,
            r.total_ms,
            r.percentile(50),
            r.percentile(95),
            r.latencies_us.iter().max().unwrap(),
            r.selected,
            r.work.nodes,
            r.work.predicates,
            r.work.routing,
            r.journal_len,
        );
    }
    println!("peak working set after the indexed run: {peak:?} bytes");

    assert_eq!(indexed.state_hash, full.state_hash, "identical semantic results (spec 28)");
    assert_eq!((indexed.selected, indexed.journal_len), (full.selected, full.journal_len));
    assert!(indexed.selected > 500, "the workload selects: {}", indexed.selected);
    assert!(indexed.work.nodes * 5 < full.work.nodes, "indexed evaluation reduces unnecessary evaluations: {} against {}", indexed.work.nodes, full.work.nodes);
    assert!(indexed.work.predicates < full.work.predicates);
    // Each event is about one instance's subject: the index puts it to that instance, the full scan to all hundred.
    assert_eq!(indexed.work.routing, ticks * EVENTS_PER_TICK);
    assert_eq!(full.work.routing, ticks * EVENTS_PER_TICK * INSTANCES);

    assert!(indexed.percentile(50) <= BUDGET_MEDIAN_US, "median epoch {} us exceeds the budget {BUDGET_MEDIAN_US} us", indexed.percentile(50));
    assert!(indexed.percentile(95) <= BUDGET_P95_US, "95th-percentile epoch {} us exceeds the budget {BUDGET_P95_US} us", indexed.percentile(95));
    if let Some(peak) = peak {
        assert!(peak <= BUDGET_PEAK_WORKING_SET_BYTES, "peak working set {peak} bytes exceeds the budget {BUDGET_PEAK_WORKING_SET_BYTES} bytes");
    }
}

fn median(us: &[u64]) -> u64 {
    let mut sorted = us.to_vec();
    sorted.sort_unstable();
    sorted[sorted.len() / 2]
}

/// The budgets of `audit/ba-car-001/BUDGETS.md`, "OM-03.T3, fix round 1", set from the measurements made before the
/// bound was implemented (D9: 1.5 times the baseline; the specification gives no number): the epoch median over the
/// last thousand ticks of the 10,000-tick run at most 1.5 times the 1,000-tick run's median; the state at tick 10,000
/// at most 1.5 times the state at tick 1,000; the peak working set at most 1.5 times the 1,000-tick run's.
const BUDGET_LATE_MEDIAN_US: u64 = 3_337;
const BUDGET_PEAK_10000_BYTES: u64 = 567_988_224;

/// OM-03.T3, the bound (spec 28: "Bound memory use with paged journal storage and indexes"; 9.3: "For a historical
/// event trigger, store the event ID and consumption scope"): the section 28 workload run to 10,000 ticks on the
/// indexed path keeps a flat epoch median and a bounded state. Release only: `cargo test --release --test
/// routing_perf -- --ignored --nocapture`.
#[test]
#[ignore = "the release measurement of BUDGETS.md OM-03.T3 (fix round 1); run with --release -- --ignored"]
fn the_section_28_workload_stays_flat_and_bounded_to_10000_ticks() {
    let ticks = 10_000;
    let run = run_workload_sampled(true, ticks, &[1_000, 10_000]);
    let peak = peak_working_set_bytes();
    let (early, late) = (median(&run.latencies_us[..1_000]), median(&run.latencies_us[ticks - 1_000..]));
    let state = |at: usize| run.state_bytes.iter().find(|(t, _)| *t == at).unwrap().1;
    println!(
        "indexed, {ticks} ticks: total {:.1} ms; epoch median ticks 1-1,000 {early} us, ticks 9,001-10,000 {late} us; p95 {} us; worst {} us; selected {}; journal {} events; state {} bytes at tick 1,000 and {} bytes at tick 10,000; peak working set {peak:?} bytes",
        run.total_ms,
        run.percentile(95),
        run.latencies_us.iter().max().unwrap(),
        run.selected,
        run.journal_len,
        state(1_000),
        state(10_000),
    );
    assert!(late <= BUDGET_LATE_MEDIAN_US, "the epoch median of the last thousand ticks, {late} us, exceeds the budget {BUDGET_LATE_MEDIAN_US} us");
    assert!(late * 2 <= early * 3, "the epoch median grows with history: {early} us at first, {late} us at the end");
    assert!(state(10_000) * 2 <= state(1_000) * 3, "the state grows with history: {} bytes at tick 1,000, {} at tick 10,000", state(1_000), state(10_000));
    if let Some(peak) = peak {
        assert!(peak <= BUDGET_PEAK_10000_BYTES, "peak working set {peak} bytes exceeds the budget {BUDGET_PEAK_10000_BYTES} bytes");
    }
}

/// OM-03.T3, the bound with consuming conditions (spec 28: "Bound memory use with paged journal storage and indexes";
/// 9.3: "For a historical event trigger, store the event ID and consumption scope"): the section 28 workload with a
/// consuming condition in every template that a hard constraint keeps from ever being selected, run to 10,000 ticks
/// on the indexed path. The events it could take are not kept one by one: the state at tick 10,000 is at most 1.5
/// times the state at tick 1,000, the epoch median stays flat and within the budget, and the peak working set within
/// its budget (`audit/ba-car-001/BUDGETS.md`, "OM-03.T3, fix round 2"). Release only: `cargo test --release --test
/// routing_perf -- --ignored --nocapture`.
#[test]
#[ignore = "the release measurement of BUDGETS.md OM-03.T3 (fix round 2); run with --release -- --ignored"]
fn the_section_28_workload_with_a_consuming_condition_never_selected_stays_bounded_to_10000_ticks() {
    let ticks = 10_000;
    let run = run_pack_sampled(held_back_pack(), true, ticks, &[1_000, 10_000]);
    let peak = peak_working_set_bytes();
    let (early, late) = (median(&run.latencies_us[..1_000]), median(&run.latencies_us[ticks - 1_000..]));
    let state = |at: usize| run.state_bytes.iter().find(|(t, _)| *t == at).unwrap().1;
    println!(
        "held back, indexed, {ticks} ticks: total {:.1} ms; epoch median ticks 1-1,000 {early} us, ticks 9,001-10,000 {late} us; p95 {} us; worst {} us; selected {}; journal {} events; state {} bytes at tick 1,000 and {} bytes at tick 10,000; peak working set {peak:?} bytes",
        run.total_ms,
        run.percentile(95),
        run.latencies_us.iter().max().unwrap(),
        run.selected,
        run.journal_len,
        state(1_000),
        state(10_000),
    );
    assert!(state(10_000) * 2 <= state(1_000) * 3, "the state grows with the events a consuming condition could take: {} bytes at tick 1,000, {} at tick 10,000", state(1_000), state(10_000));
    assert!(late <= BUDGET_LATE_MEDIAN_US, "the epoch median of the last thousand ticks, {late} us, exceeds the budget {BUDGET_LATE_MEDIAN_US} us");
    assert!(late * 2 <= early * 3, "the epoch median grows with history: {early} us at first, {late} us at the end");
    if let Some(peak) = peak {
        assert!(peak <= BUDGET_PEAK_10000_BYTES, "peak working set {peak} bytes exceeds the budget {BUDGET_PEAK_10000_BYTES} bytes");
    }
}

// ------------------------------------------------------------------------------------------- ten thousand stories

/// Ten thousand stories of the workload's templates (a hundred thousand waiting nodes), each about its own entity;
/// every tick `events_per_tick` events, each about one story's subject for one of its nodes (one in a hundred is the
/// phase the node waits for), then one epoch.
fn run_stories(stories: usize, events_per_tick: usize, ticks: usize, world_roles: bool) -> Run {
    let mut world = ReferenceNarrativeWorld::new("world:workload");
    for i in 0..stories {
        world.add_entity(&format!("ent:{i}"), "thing", true);
    }
    let mut cfg = DomainConfig::new("dom:workload", "world:workload", 1);
    set_path(&mut cfg, true);
    let mut pack = workload_pack();
    if world_roles {
        // Every role needs a type and availability check. The reference view
        // supplies subject hooks for these answers (spec 9.3).
        for g in pack.graphs.values_mut() {
            let mut subject = RoleDef::dynamic("example:subject", "thing");
            subject.mode = RoleMode::Context("subject".into());
            subject.replacement_allowed = false;
            g.add_role(subject);
            for n in g.nodes.values_mut() {
                n.roles = vec!["example:subject".into()];
            }
        }
    }
    let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    for i in 0..stories {
        dom.instantiate_graph(&format!("example:watch_{}", i % 10), BTreeMap::from([("subject".into(), Value::from(format!("ent:{i}")))]), &format!("start:{i}")).unwrap();
    }
    // The first epoch evaluates every node of every new story once; it is not what a tick costs.
    world.advance_tick(1);
    dom.process_epoch(&world, 64).unwrap();
    let mut rng = Lcg(28);
    let mut run = Run { latencies_us: Vec::with_capacity(ticks), state_bytes: Vec::new(), selected: 0, work: Work::default(), journal_len: 0, state_hash: String::new(), total_ms: 0.0 };
    let started = Instant::now();
    for _ in 0..ticks {
        world.advance_tick(1);
        world.events.clear();
        for _ in 0..events_per_tick {
            let (i, k) = (rng.next(stories as u64), rng.next(NODES_PER_INSTANCE as u64));
            let phase = if rng.next(100) == 0 { "ready" } else { "pending" };
            world.emit_event_with(&format!("example:signal_{k}"), None, vec![format!("ent:{i}")], Value::map([("phase", phase.into())]));
        }
        let t0 = Instant::now();
        let r = dom.process_epoch(&world, 64).unwrap();
        run.latencies_us.push(t0.elapsed().as_micros() as u64);
        run.selected += r.occurrences_selected;
        run.work.add(work_of(&dom));
    }
    run.total_ms = started.elapsed().as_secs_f64() * 1000.0;
    run.journal_len = dom.journal.len();
    run
}

/// A tick for ten thousand waiting stories costs what happens in it, not what waits: with nothing happening, and
/// with a hundred events about a hundred of the stories. Speed is part of the product: the budget is a millisecond.
#[test]
#[ignore = "a release measurement; run with --release -- --ignored"]
fn a_tick_for_ten_thousand_waiting_stories_costs_what_happens_in_it() {
    const STORIES: usize = 10_000;
    let quiet = run_stories(STORIES, 0, 200, false);
    let busy = run_stories(STORIES, 100, 500, false);
    // Exercise the same routing with a pinned world dependency on every node.
    // Use the same number of samples for each active case. On a short run
    // the percentile calculation picked the single worst tick for p95.
    let asking = run_stories(STORIES, 100, 500, true);
    for (name, r) in [("nothing happening", &quiet), ("100 events a tick", &busy), ("100 events a tick, every node watching its entity", &asking)] {
        println!(
            "{STORIES} waiting stories, {} waiting nodes, {name}: epoch median {} us, p95 {} us, worst {} us at measured tick {}; selected {}; nodes evaluated {}; events put to instances {}",
            STORIES * NODES_PER_INSTANCE,
            r.percentile(50),
            r.percentile(95),
            r.latencies_us.iter().max().unwrap(),
            r.latencies_us.iter().enumerate().max_by_key(|(_, t)| **t).unwrap().0 + 1,
            r.selected,
            r.work.nodes,
            r.work.routing,
        );
    }
    assert_eq!(quiet.work.nodes, 0, "a story nothing happens to is not evaluated");
    assert!(busy.selected > 0, "the stories move: {}", busy.selected);
    assert_eq!(asking.selected, busy.selected, "valid pinned bindings preserve selections");
    assert_eq!(asking.work.routing, busy.work.routing, "the same events reach the same stories");
    assert_eq!(asking.work.nodes, busy.work.nodes, "a stable subject does not wake its watchers");
    assert!(quiet.percentile(50) <= 1_000, "a quiet tick: median {} us", quiet.percentile(50));
    assert!(busy.percentile(50) <= 1_000, "a tick with a hundred events: median {} us", busy.percentile(50));
}

#[test]
fn pinned_roles_follow_their_entity_across_quiet_ticks_and_lost_hook_history() {
    let mut world = ReferenceNarrativeWorld::new("world:watch");
    let mut pack = ContentPack::new("example:roles", "1");
    let mut graph = GraphDef::new("example:wait", 1);
    let mut role = RoleDef::dynamic("example:who", "person");
    role.mode = RoleMode::Context("subject".into());
    role.require_available = true;
    role.replacement_allowed = false;
    graph.add_role(role);
    let mut node = NodeDef::new("example:ready", "arc", NodeKind::Observe);
    node.roles = vec!["example:who".into()];
    node.eligibility = CondExpr::Lit(TriBool::True);
    node.outcomes = vec![outcome("done", CondExpr::Lit(TriBool::True), 1, vec![])];
    graph.add_node(node);
    graph.completion_condition = CondExpr::Lit(TriBool::False);
    pack.add_graph(graph);
    let mut domain = OmenDomain::create_domain(DomainConfig::new("dom:watch", "world:watch", 1), pack, &world.capabilities).unwrap();
    for id in ["person:a", "person:b", "person:c"] {
        world.add_entity(id, "person", false);
        domain.instantiate_graph("example:wait", BTreeMap::from([("subject".into(), id.into())]), &format!("start:{id}")).unwrap();
    }
    assert_eq!(domain.process_epoch(&world, 64).unwrap().occurrences_selected, 0);
    world.advance_tick(1);
    domain.process_epoch(&world, 64).unwrap();
    assert_eq!(domain.last_epoch_work().nodes_evaluated, 0);
    world.set_available("person:a", true);
    assert_eq!(domain.process_epoch(&world, 64).unwrap().occurrences_selected, 1);
    assert!(domain.last_epoch_work().nodes_evaluated < 3);
    world.set_available("person:b", true);
    for _ in 0..300 { world.set_available("person:c", false); }
    assert_eq!(domain.process_epoch(&world, 64).unwrap().occurrences_selected, 1);
    world.entities.get_mut("person:c").unwrap().available = true;
    assert_eq!(domain.process_epoch(&world, 64).unwrap().occurrences_selected, 1);
}

#[test]
fn global_history_covers_existing_rows_and_invalidates_cached_views() {
    let mut world = ReferenceNarrativeWorld::new("world:history");
    let mut cfg = DomainConfig::new("dom:history", "world:history", 1);
    set_path(&mut cfg, true);
    let mut dom = OmenDomain::create_domain(cfg, workload_pack(), &world.capabilities).unwrap();
    let add = |dom: &mut OmenDomain, id: &str| dom.instantiate_graph(
        "example:watch_0", BTreeMap::from([("subject".into(), id.into())]), id,
    ).unwrap();
    let first = add(&mut dom, "first");
    let kind = "example:unwatched";
    assert!(!dom.instances[&first].seen_event_types.contains(kind));
    let before = dom.instances.clone();
    world.emit_event(kind, Value::Null);
    dom.process_epoch(&world, 64).unwrap();
    assert!(dom.instances[&first].seen_event_types.contains(kind));
    assert!(!before[&first].seen_event_types.contains(kind));
    let second = add(&mut dom, "second");
    assert!(!dom.instances[&second].seen_event_types.contains(kind));
    world.advance_tick(1);
    world.emit_event(kind, Value::Null);
    dom.process_epoch(&world, 64).unwrap();
    assert!(dom.instances[&second].seen_event_types.contains(kind));
}

#[test]
fn absolute_and_renewed_window_boundaries_sleep_until_due() {
    let mut world = ReferenceNarrativeWorld::new("world:clock");
    let mut pack = ContentPack::new("example:timer", "1");
    let mut graph = GraphDef::new("example:wait", 1);
    let event = "example:signal";
    for (id, condition) in [
        ("example:later", CondExpr::TickAtLeast(20)),
        ("example:quiet", CondExpr::Not(Box::new(CondExpr::EventWithin { event_type: event.into(), ticks: 3 }))),
    ] {
        let mut node = NodeDef::new(id, "arc", NodeKind::Observe);
        node.eligibility = condition;
        node.outcomes = vec![outcome("done", CondExpr::Lit(TriBool::True), 1, vec![])];
        graph.add_node(node);
    }
    graph.completion_condition = CondExpr::TickAtLeast(30);
    pack.add_graph(graph);
    let mut cfg = DomainConfig::new("dom:clock", "world:clock", 1);
    set_path(&mut cfg, true);
    let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    let id = dom.instantiate_graph("example:wait", BTreeMap::new(), "start").unwrap();
    for t in 1..=6 {
        world.advance_tick(1);
        if t == 1 || t == 3 { world.emit_event(event, Value::Null); }
        assert_eq!(dom.process_epoch(&world, 64).unwrap().occurrences_selected, 0);
        if t != 1 && t != 3 {
            assert_eq!(dom.last_epoch_work().nodes_evaluated, 0, "unnecessary evaluation at tick {t}");
        }
    }
    // The second signal replaces the first expiry. Tick 6 is still in range.
    world.advance_tick(1);
    assert_eq!(dom.process_epoch(&world, 64).unwrap().occurrences_selected, 1);
    world.advance_tick(14);
    assert_eq!(dom.process_epoch(&world, 64).unwrap().occurrences_selected, 1);
    world.advance_tick(9);
    dom.process_epoch(&world, 64).unwrap();
    assert!(dom.instances[&id].status.is_terminal());
}

#[test]
fn a_cooling_node_does_no_work_between_selections() {
    let mut world = ReferenceNarrativeWorld::new("world:cool");
    let mut pack = ContentPack::new("example:cool", "1");
    let mut graph = GraphDef::new("example:pulse", 1);
    let mut node = NodeDef::new("example:again", "arc", NodeKind::Observe);
    node.repeat = RepeatPolicy { scope: RepeatScope::Instance, max_count: 2, cooldown_ticks: 10, count_on_select: true };
    node.eligibility = CondExpr::Lit(TriBool::True);
    node.outcomes = vec![outcome("done", CondExpr::Lit(TriBool::True), 1, vec![])];
    graph.add_node(node);
    graph.completion_condition = CondExpr::Lit(TriBool::False);
    pack.add_graph(graph);
    let mut cfg = DomainConfig::new("dom:cool", "world:cool", 1);
    set_path(&mut cfg, true);
    let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities).unwrap();
    dom.instantiate_graph("example:pulse", BTreeMap::new(), "start").unwrap();
    assert_eq!(dom.process_epoch(&world, 64).unwrap().occurrences_selected, 1);
    for _ in 0..9 {
        world.advance_tick(1);
        assert_eq!(dom.process_epoch(&world, 64).unwrap().occurrences_selected, 0);
        assert_eq!(dom.last_epoch_work().nodes_evaluated, 0);
    }
    world.advance_tick(1);
    assert_eq!(dom.process_epoch(&world, 64).unwrap().occurrences_selected, 1);
}
