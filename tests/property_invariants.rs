//! Deterministic property-based invariant and provider-boundary fault-injection tests
//! (OM-R03.T5; spec 30.1 last paragraph: "Use property-based tests for random valid graphs,
//! input duplication, lifecycle transitions, and budget exhaustion. Use fault injection at every
//! boundary between outbox commitment, dispatch, receipt, and outcome commitment.").

use nexus::{
    Cursor, ErrorCode, Event, EventFilter, Frontier, Intent, NarrativeRunner, NexusError, Observer, Provider, Receipt, Result, Revision,
    ServiceDescriptor, SharedQuery, Tick, Value,
};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{
    BudgetScope, BudgetUnit, CondExpr, ConstraintDef, ContentPack, DomainConfig, EdgeDef, EdgeKind, EscalationStep,
    EventScope, FailurePolicy, GraphDef, InstanceStatus, NarrativeBudget, NarrativeEffect, NodeDef, NodeKind, ObligationDef,
    OccurrenceStatus, OmenDomain, OutcomeDef, RepeatPolicy, RepeatScope, RequestStatus, RoleDef, RoleMode, TriBool,
};
use std::collections::BTreeMap;

/// Deterministic SplitMix64 PRNG so every property test is 100% reproducible across runs and platforms.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn chance(&mut self, num: usize, den: usize) -> bool {
        self.range(den) < num
    }
}

/// Generates a random valid graph exercising roles, all node kinds, edges, constraints, obligations, repeats, and timeouts.
fn generate_valid_graph(rng: &mut Rng, graph_idx: usize) -> GraphDef {
    let gid = format!("prop:g{graph_idx}");
    let mut g = GraphDef::new(&gid, 1);
    let num_roles = 2 + rng.range(3);
    for r in 0..num_roles {
        let rid = format!("prop:r{r}");
        let mut rd = RoleDef::dynamic(&rid, "person");
        rd.mode = match r {
            0 => RoleMode::Context("subject".into()),
            1 if rng.chance(1, 2) => RoleMode::Fixed("p:0".into()),
            2 if rng.chance(1, 2) => RoleMode::Collective,
            _ => RoleMode::Dynamic,
        };
        if rd.mode == RoleMode::Collective {
            rd.min_cardinality = 1;
            rd.max_cardinality = 2;
        }
        rd.require_available = rng.chance(2, 3);
        rd.replacement_allowed = rng.chance(3, 4);
        if r > 0 && rng.chance(1, 3) {
            rd.distinct_from.push("prop:r0".into());
        }
        if rng.chance(1, 3) {
            rd.required_fact = Some("prop:clue".into());
        }
        g.add_role(rd);
    }

    let num_nodes = 4 + rng.range(5);
    let event_types = ["prop:ev0", "prop:ev1", "prop:ev2"];
    for n in 0..num_nodes {
        let nid = format!("prop:n{n}");
        let kind = match rng.range(5) {
            0 => NodeKind::Observe,
            1 => NodeKind::WorldAction,
            2 => NodeKind::HostTask,
            3 => NodeKind::Disclose,
            _ => NodeKind::Narrative,
        };
        let mut nd = NodeDef::new(&nid, "main", kind);
        nd.priority = (rng.range(40) as i64) - 10;
        nd.cost = 1 + (rng.range(3) as i64);
        if rng.chance(2, 3) {
            let r_pick = format!("prop:r{}", rng.range(num_roles));
            nd.roles.push(r_pick);
        }
        if rng.chance(1, 3) {
            nd.exclusion_keys.push(format!("prop:key{}", rng.range(3)));
        }
        nd.repeat = RepeatPolicy {
            scope: if !nd.roles.is_empty() && rng.chance(1, 3) {
                RepeatScope::Binding { roles: vec![nd.roles[0].clone()] }
            } else {
                RepeatScope::Instance
            },
            max_count: 1 + (rng.range(3) as u32),
            cooldown_ticks: rng.range(3) as Tick,
            count_on_select: rng.chance(1, 2),
        };
        nd.eligibility = match rng.range(5) {
            0 => CondExpr::Lit(TriBool::True),
            1 => CondExpr::EventOccurred { event_type: event_types[rng.range(event_types.len())].into() },
            2 => CondExpr::EventMatched {
                event_type: event_types[rng.range(event_types.len())].into(),
                scope: if !nd.roles.is_empty() && rng.chance(1, 2) { EventScope::Role } else { EventScope::Instance },
                role_id: if !nd.roles.is_empty() { Some(nd.roles[0].clone()) } else { None },
                payload_equals: BTreeMap::new(),
                consume: rng.chance(1, 2).then(|| format!("prop:scope_{n}")),
            },
            3 => CondExpr::WorldFactEquals { key: "prop:flag".into(), value: Value::Bool(true) },
            _ => CondExpr::TickAtLeast((1 + rng.range(3)) as Tick),
        };
        // Ensure role_id only set when scope is Role.
        if let CondExpr::EventMatched { scope, role_id, .. } = &mut nd.eligibility {
            if *scope != EventScope::Role {
                *role_id = None;
            }
        }
        match kind {
            NodeKind::WorldAction => {
                nd.start_effects.push(NarrativeEffect::RequestWorldAction { action_type: format!("prop:act{n}"), actor_role: None, parameters: Value::map([]) });
                nd.outcomes.push(OutcomeDef { id: "ok".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] });
                nd.failure_policy = match rng.range(4) {
                    0 => FailurePolicy::Fail,
                    1 => FailurePolicy::Retry { max_attempts: 2 },
                    2 => FailurePolicy::Suspend,
                    _ => FailurePolicy::Invalidate,
                };
                if rng.chance(1, 3) {
                    nd.timeout_ticks = Some((2 + rng.range(3)) as Tick);
                }
            }
            NodeKind::HostTask => {
                nd.start_effects.push(NarrativeEffect::RequestHostTask { task_type: format!("prop:task{n}"), parameters: Value::map([]) });
                nd.outcomes.push(OutcomeDef { id: "ok".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] });
            }
            NodeKind::Disclose => {
                nd.start_effects.push(NarrativeEffect::RequestDisclosure { audience_id: "aud:all".into(), content_ref: format!("prop:doc{n}"), parameters: Value::map([]) });
                nd.outcomes.push(OutcomeDef { id: "ok".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] });
            }
            NodeKind::Observe | NodeKind::Narrative => {
                let mut effects = Vec::new();
                if rng.chance(1, 2) {
                    effects.push(NarrativeEffect::EstablishAssertion { proposition: format!("prop:assert{n}"), perspective: "narrator".into() });
                }
                nd.outcomes.push(OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects });
            }
        }
        g.add_node(nd);
    }

    // Add acyclic forward edges between nodes.
    let mut eid = 0;
    for src in 0..num_nodes {
        for dst in (src + 1)..num_nodes {
            if rng.chance(1, 4) {
                eid += 1;
                let kind = match rng.range(7) {
                    0 => EdgeKind::Requires,
                    1 => EdgeKind::Enables,
                    2 => EdgeKind::Excludes,
                    3 => EdgeKind::Invalidates,
                    4 => EdgeKind::Suspends,
                    5 => EdgeKind::Resumes,
                    _ => EdgeKind::Escalates,
                };
                // Spec 10: an edge between nodes that repeat names the occurrence it means. Escalation acts on a node's
                // urgency, so it can only mean any.
                let correlation = Some(match rng.range(3) {
                    _ if kind == EdgeKind::Escalates => omen::BindingCorrelation::Any,
                    0 => omen::BindingCorrelation::Any,
                    1 => omen::BindingCorrelation::Latest,
                    _ => omen::BindingCorrelation::Occurrence { ordinal: 1 },
                });
                g.add_edge(EdgeDef {
                    id: format!("prop:e{eid}"),
                    source_node: format!("prop:n{src}"),
                    target_node: format!("prop:n{dst}"),
                    source_outcome: Some("ok".into()),
                    kind,
                    instance_scope: omen::EdgeScope::Instance,
                    correlation,
                    token: matches!(kind, EdgeKind::Enables | EdgeKind::Suspends | EdgeKind::Resumes).then(|| "prop:tok".into()),
                    urgency_delta: if kind == EdgeKind::Escalates { 5 } else { 0 },
                    obligation_status: None,
                });
            }
        }
    }

    // Add an obligation opened on node 0 with an escalation step before deadline.
    g.add_obligation(ObligationDef {
        id: "prop:ob0".into(),
        open_on: "prop:n0".into(),
        permitted_dispositions: vec!["settled".into(), "waived".into()],
        deadline_ticks: 4,
        escalation: vec![EscalationStep { id: "esc0".into(), after_ticks: 2, urgency_delta: 5, target_node: Some("prop:n1".into()), activate_gate: Some("prop:late".into()) }],
        closure_required: rng.chance(1, 2),
    });

    // Add one random constraint.
    if rng.chance(1, 2) {
        g.add_constraint(ConstraintDef {
            id: "prop:c0".into(),
            target_node: Some(format!("prop:n{}", rng.range(num_nodes))),
            condition: CondExpr::WorldFactEquals { key: "prop:block".into(), value: Value::Bool(true) },
            hard: rng.chance(1, 2),
            soft_penalty: 5,
            reason_code: "PROP_BLOCK".into(),
            ..ConstraintDef::default()
        });
    }

    g.completion_condition = CondExpr::Lit(TriBool::False);
    g
}

#[test]
fn om_r03_t5_property_random_valid_graphs_preserve_invariants_indexed_parity_and_restore() {
    for seed in 1u64..=30 {
        let mut rng = Rng(seed * 7919);
        let mut pack = ContentPack::new("prop:pack", "1");
        let g = generate_valid_graph(&mut rng, seed as usize);
        pack.add_graph(g);
        let rep = OmenDomain::validate_content(&pack);
        assert!(rep.valid, "seed {seed}: generated graph invalid: {:?}", rep.diagnostics);

        let mut world = ReferenceNarrativeWorld::new("prop:world");
        for p in 0..4 {
            world.add_entity(&format!("p:{p}"), "person", true);
            if rng.chance(2, 3) {
                world.set_belief(&format!("p:{p}"), "prop:clue", true);
            }
        }

        let make = |indexed: bool| {
            let mut cfg = DomainConfig::new("prop:dom", "prop:world", seed);
            cfg.indexed_routing = indexed;
            let mut dom = OmenDomain::create_domain(cfg, pack.clone(), &world.capabilities()).unwrap();
            dom.instantiate_graph(&format!("prop:g{seed}"), BTreeMap::from([("subject".into(), "p:1".into())]), "cmd:start").unwrap();
            dom
        };
        let mut idx = make(true);
        let mut full = make(false);

        let mut cmd_seq = 0u64;
        for step in 0..8 {
            world.advance_tick(1);
            world.set_fact("prop:flag", Value::Bool(rng.chance(1, 2)));
            world.set_fact("prop:block", Value::Bool(rng.chance(1, 4)));
            if rng.chance(2, 3) {
                let et = format!("prop:ev{}", rng.range(3));
                let subj = format!("p:{}", rng.range(4));
                world.emit_event_with(&et, None, vec![subj], Value::map([]));
            }
            let r_idx = idx.process_epoch(&world, 16).unwrap();
            let r_full = full.process_epoch(&world, 16).unwrap();
            assert_eq!(r_idx, r_full, "seed {seed} step {step}: indexed != full");
            assert_eq!(idx.state_hash(), full.state_hash(), "seed {seed} step {step}: state_hash diverged");
            assert_eq!(idx.journal, full.journal, "seed {seed} step {step}: journal diverged");
            idx.check_invariants().unwrap();
            full.check_invariants().unwrap();

            // Drive pending requests with random outcomes identically on both domains.
            let pending = idx.read_pending_requests(None);
            for req in pending {
                if req.status == RequestStatus::CancelRequested {
                    continue;
                }
                cmd_seq += 1;
                let cid = format!("cmd:{cmd_seq}");
                if req.target_adapter == "disclosure" {
                    let payload = Value::map([("request_id", req.request_id.as_str().into())]);
                    idx.submit_input(&cid, "core:acknowledge_disclosure", None, payload.clone()).unwrap();
                    full.submit_input(&cid, "core:acknowledge_disclosure", None, payload).unwrap();
                } else {
                    let st = if rng.chance(2, 3) { "completed" } else { "failed" };
                    let payload = Value::map([("request_id", req.request_id.as_str().into()), ("status", st.into())]);
                    idx.submit_input(&cid, "core:record_task_result", None, payload.clone()).unwrap();
                    full.submit_input(&cid, "core:record_task_result", None, payload).unwrap();
                }
            }

            // Checkpoint round-trip at mid-run.
            if step == 4 {
                let cp = idx.export_checkpoint();
                let mut restored = OmenDomain::create_domain(idx.cfg.clone(), pack.clone(), &world.capabilities()).unwrap();
                restored.restore_checkpoint(&cp).unwrap();
                assert_eq!(restored.state_hash(), idx.state_hash());
                restored.check_invariants().unwrap();
                idx = restored;
            }
        }
    }
}

#[test]
fn om_r03_t5_property_input_duplication_and_conflict_never_mutate_or_repeat_effects() {
    let mut rng = Rng(0x5eed_cafe);
    let mut pack = ContentPack::new("prop:dup", "1");
    pack.add_graph(generate_valid_graph(&mut rng, 99));
    let mut world = ReferenceNarrativeWorld::new("prop:world");
    for p in 0..4 {
        world.add_entity(&format!("p:{p}"), "person", true);
        world.set_belief(&format!("p:{p}"), "prop:clue", true);
    }
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "prop:world", 1), pack, &world.capabilities()).unwrap();
    let inst = dom.instantiate_graph("prop:g99", BTreeMap::from([("subject".into(), "p:1".into())]), "cmd:inst").unwrap();

    let mut committed: Vec<(String, String, Value, Receipt)> = vec![(
        "cmd:inst".into(),
        "core:instantiate_graph".into(),
        Value::map([("graph_id", "prop:g99".into()), ("context", Value::map([("subject", "p:1".into())]))]),
        Provider::status(&dom, "cmd:inst").unwrap(),
    )];

    for step in 0..10 {
        world.advance_tick(1);
        world.set_fact("prop:flag", Value::Bool(true));
        world.emit_event_with("prop:ev0", None, vec!["p:1".into()], Value::map([]));
        dom.process_epoch(&world, 16).unwrap();

        for req in dom.read_pending_requests(None) {
            if req.status == RequestStatus::CancelRequested {
                continue;
            }
            let cid = format!("cmd:res:{step}:{}", req.request_id);
            let (ty, payload) = if req.target_adapter == "disclosure" {
                ("core:acknowledge_disclosure".to_string(), Value::map([("request_id", req.request_id.as_str().into())]))
            } else {
                ("core:record_task_result".to_string(), Value::map([("request_id", req.request_id.as_str().into()), ("status", "completed".into())]))
            };
            let receipt = dom.submit_input(&cid, &ty, None, payload.clone()).unwrap();
            committed.push((cid, ty, payload, receipt));
        }

        // Randomly replay previously committed inputs (must return identical receipt & zero mutation)
        // and submit conflicting payloads under existing command IDs (must fail DuplicateConflict & zero mutation).
        for _ in 0..5 {
            let idx = rng.range(committed.len());
            let (cid, ty, payload, orig_receipt) = &committed[idx];
            let hash_before = dom.state_hash();
            let jlen_before = dom.journal.len();
            let replay = dom.submit_input(cid, ty, None, payload.clone()).unwrap();
            assert_eq!(&replay, orig_receipt, "replayed input must return identical receipt");
            assert_eq!(dom.state_hash(), hash_before, "replay must not mutate state");
            assert_eq!(dom.journal.len(), jlen_before, "replay must not emit duplicate journal events");

            let mut mutated = payload.clone();
            if let Value::Map(m) = &mut mutated {
                m.insert("_tamper".into(), Value::Int(12345));
            }
            let err = dom.submit_input(cid, ty, None, mutated).unwrap_err();
            assert_eq!(err.code, ErrorCode::DuplicateConflict);
            assert_eq!(dom.state_hash(), hash_before);
            assert_eq!(dom.journal.len(), jlen_before);
        }
        dom.check_invariants().unwrap();
    }
    assert!(dom.instances.contains_key(&inst));
}

#[test]
fn om_r03_t5_property_lifecycle_transitions_and_budget_exhaustion_preserve_invariants() {
    for seed in 1u64..=20 {
        let mut rng = Rng(seed * 3571);
        let mut g = GraphDef::new("prop:life", 1);
        for i in 0..5 {
            let mut n = NodeDef::new(&format!("prop:n{i}"), "main", NodeKind::WorldAction);
            n.priority = 10 + (i as i64);
            n.cost = 1 + (rng.range(3) as i64);
            n.timeout_ticks = Some((2 + rng.range(3)) as Tick);
            n.start_effects.push(NarrativeEffect::RequestWorldAction { action_type: "prop:act".into(), actor_role: None, parameters: Value::map([]) });
            n.outcomes.push(OutcomeDef { id: "done".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] });
            n.failure_policy = FailurePolicy::Retry { max_attempts: 2 };
            g.add_node(n);
        }
        g.completion_condition = CondExpr::Lit(TriBool::False);
        let mut pack = ContentPack::new("prop:life_pack", "1");
        pack.add_graph(g);

        let mut world = ReferenceNarrativeWorld::new("prop:w");
        let mut cfg = DomainConfig::new("prop:d", "prop:w", seed);
        cfg.max_occurrences_per_epoch = 1 + rng.range(3);
        cfg.budgets = vec![NarrativeBudget {
            id: "prop:b".into(),
            scope: BudgetScope::Domain,
            capacity: 2 + (rng.range(3) as i64),
            unit: if rng.chance(1, 2) { BudgetUnit::Occurrences } else { BudgetUnit::Cost },
            replenish_ticks: (1 + rng.range(3)) as Tick,
        }];
        let mut dom = OmenDomain::create_domain(cfg, pack, &world.capabilities()).unwrap();
        let inst = dom.instantiate_graph("prop:life", BTreeMap::new(), "cmd:s").unwrap();

        let mut terminal_snapshots: BTreeMap<String, (OccurrenceStatus, Option<String>)> = BTreeMap::new();
        let mut cmd = 0u64;
        for step in 0..8 {
            if rng.chance(2, 3) {
                world.advance_tick(1);
            }
            let budget = 1 + rng.range(4);
            let r = dom.process_epoch(&world, budget).unwrap();
            assert_eq!(r.work_limit_reached, r.continuation.is_some(), "seed {seed} step {step}: work_limit_reached matches continuation");
            dom.check_invariants().unwrap();

            // Record every terminal occurrence and verify no previously terminal occurrence ever changed or reopened.
            for o in dom.instances[&inst].occurrences.values() {
                if let Some((prev_st, prev_out)) = terminal_snapshots.get(&o.occurrence_id) {
                    assert_eq!((o.status, o.outcome_id.clone()), (*prev_st, prev_out.clone()), "terminal occurrence mutated");
                } else if o.status.is_terminal() {
                    terminal_snapshots.insert(o.occurrence_id.clone(), (o.status, o.outcome_id.clone()));
                }
            }

            // Inject random lifecycle commands (valid and intentionally illegal).
            let occ_ids: Vec<String> = dom.instances[&inst].occurrences.keys().cloned().collect();
            for oid in occ_ids {
                if rng.chance(1, 3) {
                    cmd += 1;
                    let was_term = dom.instances[&inst].occurrences[&oid].status.is_terminal();
                    let hash_before = dom.state_hash();
                    let res = dom.submit_input(
                        &format!("cmd:{cmd}"),
                        "core:cancel_occurrence",
                        None,
                        Value::map([("instance_id", inst.as_str().into()), ("occurrence_id", oid.as_str().into())]),
                    );
                    if was_term {
                        assert_eq!(res.unwrap_err().code, ErrorCode::InvalidTransition);
                        assert_eq!(dom.state_hash(), hash_before);
                    } else {
                        res.unwrap();
                        assert_eq!(dom.instances[&inst].occurrences[&oid].status, OccurrenceStatus::Cancelled);
                    }
                }
            }
            let open_reqs: Vec<String> = dom.read_pending_requests(Some("world")).iter().map(|r| r.request_id.clone()).collect();
            for rid in open_reqs {
                if rng.chance(1, 2) {
                    cmd += 1;
                    let st = ["completed", "failed", "cancelled", "expired"][rng.range(4)];
                    dom.submit_input(&format!("cmd:{cmd}"), "core:record_task_result", None, Value::map([("request_id", rid.as_str().into()), ("status", st.into())])).unwrap();
                }
            }
            if step == 6 && dom.instances[&inst].status == InstanceStatus::Running && rng.chance(1, 2) {
                cmd += 1;
                dom.submit_input(&format!("cmd:{cmd}"), "core:cancel_instance", None, Value::map([("instance_id", inst.as_str().into())])).unwrap();
                assert_eq!(dom.instances[&inst].status, InstanceStatus::Cancelled);
                // Cancelling a terminal instance must fail closed.
                cmd += 1;
                assert_eq!(
                    dom.submit_input(&format!("cmd:{cmd}"), "core:cancel_instance", None, Value::map([("instance_id", inst.as_str().into())])).unwrap_err().code,
                    ErrorCode::InvalidTransition
                );
            }
            dom.check_invariants().unwrap();
        }
    }
}

#[test]
fn om_r03_t5_provider_boundary_fault_injection_preserves_invariants_and_recovers() {
    struct FlakyProvider {
        w: ReferenceNarrativeWorld,
        fail_events: Option<ErrorCode>,
        fail_query: bool,
    }
    impl Provider for FlakyProvider {
        fn describe(&self) -> ServiceDescriptor {
            let mut d = ServiceDescriptor::new(self.w.world_id(), "flaky", "1");
            d.capabilities = self.w.capabilities();
            d
        }
        fn get_frontier(&self, _scope: &str) -> Result<Frontier> {
            Ok(Frontier { revision: Revision(format!("r{}", self.w.revision())), cursor: self.w.cursor(), tick: self.w.tick() })
        }
        fn query_at(&self, _f: Option<&Frontier>, q: &Value, _o: &Observer) -> Result<nexus::provider::ProjectionPage> {
            if self.fail_query {
                return Err(NexusError::new(ErrorCode::ProviderUnavailable, "injected query failure"));
            }
            let items = match SharedQuery::try_from_value(q)? {
                Some(SharedQuery::EntitiesOfType { entity_type }) => self.w.entities_of_type(&entity_type).into_iter().map(|id| Value::map([("id", id.into())])).collect(),
                Some(SharedQuery::EntityAvailable { entity_id }) => self.w.entity_available(&entity_id).map(|a| Value::map([("available", a.into())])).into_iter().collect(),
                Some(SharedQuery::WorldFact { predicate, .. }) => self.w.fact(&predicate).map(|v| Value::map([("value", v)])).into_iter().collect(),
                _ => vec![],
            };
            Ok(nexus::provider::ProjectionPage { frontier: self.get_frontier("world")?, items })
        }
        fn read_events(&self, _scope: &str, after: Cursor, through: Option<Cursor>, _f: &EventFilter, _o: &Observer, limit: usize) -> Result<nexus::provider::EventPage> {
            if let Some(code) = self.fail_events {
                return Err(NexusError::new(code, "injected event read fault"));
            }
            let mut evs: Vec<Event> = self.w.events_since(after).into_iter().filter(|e| through.map_or(true, |t| e.sequence <= t)).collect();
            evs.truncate(limit);
            let next_cursor = evs.last().map_or(after, |e| e.sequence);
            Ok(nexus::provider::EventPage { events: evs.into_iter().map(Into::into).collect(), next_cursor, frontier: self.get_frontier("world")? })
        }
        fn submit(&mut self, _i: &Intent) -> Result<Receipt> {
            Err(NexusError::new(ErrorCode::Unsupported, "read-only"))
        }
        fn status(&self, _id: &str) -> Result<Receipt> {
            Err(NexusError::new(ErrorCode::UnknownReference, "none"))
        }
    }

    let mut g = GraphDef::new("prop:flaky", 1);
    g.add_role(RoleDef::dynamic("prop:actor", "person"));
    let mut n = NodeDef::new("prop:act", "main", NodeKind::Observe);
    n.roles = vec!["prop:actor".into()];
    n.eligibility = CondExpr::All(vec![
        CondExpr::EventOccurred { event_type: "prop:go".into() },
        CondExpr::WorldFactEquals { key: "prop:ready".into(), value: Value::Bool(true) },
    ]);
    n.outcomes = vec![OutcomeDef { id: "ok".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(n);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    let mut pack = ContentPack::new("prop:flaky_pack", "1");
    pack.add_graph(g);

    let mut fp = FlakyProvider { w: ReferenceNarrativeWorld::new("w:flaky"), fail_events: None, fail_query: false };
    fp.w.add_entity("p:1", "person", true);
    fp.w.set_fact("prop:ready", Value::Bool(true));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d:flaky", "w:flaky", 1), pack, &fp.w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("prop:flaky", BTreeMap::new(), "cmd:s").unwrap();
    let obs = Observer::unrestricted("omen");

    // 1. A provider event-read fault (HISTORY_GAP code) authorizes nothing: the node's event is not delivered,
    //    nothing is selected, and every invariant holds.
    fp.w.advance_tick(1);
    fp.w.emit_event("prop:go", Value::map([]));
    fp.fail_events = Some(ErrorCode::HistoryGap);
    let r = NarrativeRunner::run_epoch(&mut dom, &fp, &obs, 10).unwrap();
    assert_eq!(r.get("occurrences_selected"), Some(&Value::Int(0)));
    assert!(dom.instances[&inst].occurrences.is_empty());
    dom.check_invariants().unwrap();

    // 2. ProviderUnavailable on read_events (spec 22.2, tw 523): surfaces PROVIDER_UNAVAILABLE as the epoch's code
    //    without mutating committed narrative state (before: silently read as empty page).
    fp.fail_events = Some(ErrorCode::ProviderUnavailable);
    let before_hash = dom.state_hash();
    let r = NarrativeRunner::run_epoch(&mut dom, &fp, &obs, 10).unwrap();
    assert_eq!(r.get("code"), Some(&ErrorCode::ProviderUnavailable.as_str().into()), "a failed event read surfaces PROVIDER_UNAVAILABLE");
    assert_eq!((r.get("events_processed"), r.get("occurrences_selected")), (Some(&Value::Int(0)), Some(&Value::Int(0))));
    assert_eq!(dom.state_hash(), before_hash, "failed read must not mutate narrative state");
    assert!(dom.instances[&inst].occurrences.is_empty());
    dom.check_invariants().unwrap();

    // 3. Query failure returns Unknown (cannot authorize selection), zero selections, invariants hold.
    fp.fail_events = None;
    fp.fail_query = true;
    let r = NarrativeRunner::run_epoch(&mut dom, &fp, &obs, 10).unwrap();
    assert_eq!(r.get("occurrences_selected"), Some(&Value::Int(0)));
    dom.check_invariants().unwrap();

    // 4. Provider recovers -> node selects cleanly and invariants hold.
    fp.fail_query = false;
    let r = NarrativeRunner::run_epoch(&mut dom, &fp, &obs, 10).unwrap();
    assert_eq!(r.get("occurrences_selected"), Some(&Value::Int(1)));
    assert!(dom.instances[&inst].occurrences.values().any(|o| o.node_id == "prop:act" && o.status == OccurrenceStatus::Resolved));
    dom.check_invariants().unwrap();
}
