//! Spec 10: "Edges shall identify source node, target node, source outcome filter, instance scope, binding
//! correlation, and operation ... Use an explicit correlation rule for repeated nodes: same binding key, latest
//! matching occurrence, any matching occurrence, or a specified occurrence. Reject ambiguous references." and AT-42
//! ("One instance does not alter another except through declared shared scope"). OM-R04.T4.
//! Before: the loader refused \`instance_scope\` and \`binding_correlation\` UNSUPPORTED and an edge read every
//! occurrence of its source and acted on every occurrence of its target in one instance.

use nexus::{json, ErrorCode, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, BindingCorrelation, ContentPack, DomainConfig, EdgeScope, OccurrenceStatus, OmenDomain, RequestStatus};
use std::collections::BTreeMap;

fn pack_with(nodes: &str, edges: &str, extra: &str) -> nexus::Result<ContentPack> {
    let text = format!(
        r#"{{"pack_id": "t:pack", "graphs": {{"t:g": {{"nodes": {nodes}, "edges": {edges}, "completion_condition": {{"op": "lit", "value": "false"}}{extra}}}}}}}"#
    );
    load::content_pack(&json::parse(&text).expect("test JSON parses"))
}

/// A node that resolves at once when the fact go:<name> is true with the outcome the fact ans:<name> names
/// (yes, no, or done when the fact is absent).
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
            "outcomes": [{{"id": "done", "when": {{"op": "request_result_is", "value": "completed"}}, "order": 1}},
                         {{"id": "failed", "when": {{"op": "request_result_is", "value": "failed"}}, "order": 2}}]}}"#
    )
}

fn edge(id: &str, kind: &str, source: &str, target: &str, extra: &str) -> String {
    format!(r#"{{"id": "t:{id}", "kind": "{kind}", "source": "t:{source}", "target": "t:{target}"{extra}}}"#)
}

const ROLE_R: &str = r#", "roles": [{"id": "t:r", "entity_type": "individual", "binding_scope": "occurrence"}]"#;

fn t() -> Value {
    true.into()
}

fn people() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("w");
    for p in ["person:a", "person:b", "person:c"] {
        w.add_entity(p, "individual", true);
    }
    w
}

/// A world and a domain with some instances of t:g.
struct Rig {
    w: ReferenceNarrativeWorld,
    dom: OmenDomain,
    insts: Vec<String>,
}

impl Rig {
    fn new(p: ContentPack, contexts: &[&[(&str, &str)]]) -> Self {
        let w = people();
        let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).expect("valid pack");
        let insts = contexts
            .iter()
            .enumerate()
            .map(|(i, ctx)| dom.instantiate_graph("t:g", ctx.iter().map(|(k, v)| (k.to_string(), Value::from(*v))).collect::<BTreeMap<_, _>>(), &format!("cmd:start{i}")).unwrap())
            .collect();
        Rig { w, dom, insts }
    }

    fn one(p: ContentPack) -> Self {
        Rig::new(p, &[&[]])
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

    fn occs(&self, inst: usize, node: &str) -> Vec<omen::Occurrence> {
        let mut v: Vec<_> = self.dom.instances[&self.insts[inst]].occurrences.values().filter(|o| o.node_id == format!("t:{node}")).cloned().collect();
        v.sort_by_key(|o| (o.selected_tick, o.occurrence_id.trim_start_matches("occurrence:").parse::<u64>().unwrap()));
        v
    }

    fn statuses(&self, inst: usize, node: &str) -> Vec<OccurrenceStatus> {
        self.occs(inst, node).iter().map(|o| o.status).collect()
    }

    fn reason(r: &omen::EpochResult, inst: &str, node: &str) -> Option<String> {
        r.deferred.iter().find(|(i, n, _)| i == inst && *n == format!("t:{node}")).map(|(_, _, why)| why.clone())
    }

    fn answer(&mut self, cmd: &str, inst: usize, node: &str, which: usize, status: &str) {
        let req = self.occs(inst, node)[which].request_ids[0].clone();
        self.dom.submit_input(cmd, "core:record_task_result", None, Value::map([("request_id", req.as_str().into()), ("status", status.into())])).unwrap();
    }

    fn edge_events(&self, inst: usize) -> Vec<String> {
        self.dom.journal.iter().filter(|e| e.event_type == "edge.processed" && e.instance_id == self.insts[inst]).map(|e| e.payload.get("edge_id").and_then(Value::as_str).unwrap().to_string()).collect()
    }
}

fn codes(p: &ContentPack) -> Vec<(String, String)> {
    OmenDomain::validate_content(p).diagnostics.into_iter().filter(|d| d.severity == "error").map(|d| (d.code, d.definition_id)).collect()
}

// ---------------------------------------------------------------------------------------------------- the data

#[test]
fn the_loader_reads_instance_scope_and_every_binding_correlation_and_refuses_what_it_cannot_read() {
    let nodes = format!("[{}, {}]", step("s", r#", "repeat": {"max_count": 3}"#), step("t", ""));
    let edges = format!(
        "[{}, {}, {}, {}, {}, {}]",
        edge("e_default", "requires", "s", "t", ""),
        edge("e_graph_any", "requires", "s", "t", r#", "instance_scope": "graph", "binding_correlation": "any""#),
        edge("e_latest", "requires", "s", "t", r#", "binding_correlation": "latest""#),
        edge("e_key", "requires", "s", "t", r#", "binding_correlation": {"kind": "same_binding_key", "roles": ["t:r"]}"#),
        edge("e_key_all", "requires", "s", "t", r#", "binding_correlation": "same_binding_key""#),
        edge("e_nth", "requires", "s", "t", r#", "instance_scope": "instance", "binding_correlation": {"kind": "occurrence", "ordinal": 2}"#),
    );
    let p = pack_with(&nodes, &edges, "").expect("every form loads");
    let e: BTreeMap<&str, &omen::EdgeDef> = p.graphs["t:g"].edges.iter().map(|e| (e.id.as_str(), e)).collect();
    assert_eq!((e["t:e_default"].instance_scope, e["t:e_default"].correlation.clone()), (EdgeScope::Instance, None), "an edge that says nothing declares nothing");
    assert_eq!((e["t:e_graph_any"].instance_scope, e["t:e_graph_any"].correlation.clone()), (EdgeScope::Graph, Some(BindingCorrelation::Any)));
    assert_eq!(e["t:e_latest"].correlation, Some(BindingCorrelation::Latest));
    assert_eq!(e["t:e_key"].correlation, Some(BindingCorrelation::SameBindingKey { roles: vec!["t:r".into()] }));
    assert_eq!(e["t:e_key_all"].correlation, Some(BindingCorrelation::SameBindingKey { roles: vec![] }));
    assert_eq!(e["t:e_nth"].correlation, Some(BindingCorrelation::Occurrence { ordinal: 2 }));

    // What it cannot read is refused with the field named, never read as something else.
    let refuse = |extra: &str| -> nexus::NexusError { pack_with(&nodes, &format!("[{}]", edge("bad", "requires", "s", "t", extra)), "").expect_err(extra) };
    for extra in [
        r#", "instance_scope": "world""#,
        r#", "instance_scope": 3"#,
        r#", "binding_correlation": "sometimes""#,
        r#", "binding_correlation": "occurrence""#,
        r#", "binding_correlation": {"kind": "occurrence"}"#,
        r#", "binding_correlation": {"kind": "occurrence", "ordinal": 0}"#,
        r#", "binding_correlation": {"kind": "latest", "roles": ["t:r"]}"#,
        r#", "binding_correlation": {"roles": ["t:r"]}"#,
        r#", "binding_correlation": 7"#,
    ] {
        let err = refuse(extra);
        assert_eq!(err.code, ErrorCode::InvalidSchema, "{extra}: {err:?}");
        assert!(err.message.contains("t:bad"), "{extra}: the edge is named: {}", err.message);
    }
}

#[test]
fn the_validator_rejects_ambiguous_and_impossible_references_with_the_edge_named() {
    let two_roles = r#", "roles": [{"id": "t:r", "entity_type": "individual"}, {"id": "t:q", "entity_type": "individual"}]"#;
    let rep = |roles: &str| format!(r#", "repeat": {{"max_count": 3}}{roles}"#);
    let build = |s_extra: &str, t_extra: &str, e: &str| pack_with(&format!("[{}, {}]", step("s", s_extra), step("t", t_extra)), &format!("[{}]", edge("e", "requires", "s", "t", e)), two_roles).unwrap();

    // Both ends can have several occurrences and the edge says which it means: ambiguous.
    let p = build(&rep(""), &rep(""), "");
    assert_eq!(codes(&p), vec![("AMBIGUOUS_REFERENCE".to_string(), "t:e".to_string())]);
    // The same, with each rule said, is fine.
    for rule in [r#", "binding_correlation": "any""#, r#", "binding_correlation": "latest""#, r#", "binding_correlation": {"kind": "occurrence", "ordinal": 2}"#] {
        assert_eq!(codes(&build(&rep(""), &rep(""), rule)), vec![], "{rule}");
    }
    // One end that cannot repeat leaves nothing to be ambiguous about.
    assert_eq!(codes(&build(&rep(""), "", "")), vec![]);
    assert_eq!(codes(&build("", &rep(""), "")), vec![]);
    // A binding-scoped repeat can have several occurrences though each key has one.
    let binding = r#", "repeat": {"scope": "binding", "key_roles": ["t:r"]}, "roles": ["t:r"]"#;
    assert_eq!(codes(&build(binding, binding, "")), vec![("AMBIGUOUS_REFERENCE".to_string(), "t:e".to_string())]);

    // Same binding key: the roles named must be roles both nodes have; none named, both must share one.
    let r_only = r#", "roles": ["t:r"]"#;
    let q_only = r#", "roles": ["t:q"]"#;
    assert_eq!(codes(&build(r_only, q_only, r#", "binding_correlation": "same_binding_key""#)), vec![("AMBIGUOUS_REFERENCE".to_string(), "t:e".to_string())], "no role in common");
    assert_eq!(codes(&build(r_only, r_only, r#", "binding_correlation": "same_binding_key""#)), vec![]);
    assert_eq!(codes(&build(r_only, q_only, r#", "binding_correlation": {"kind": "same_binding_key", "roles": ["t:r"]}"#)), vec![("UNKNOWN_REFERENCE".to_string(), "t:e".to_string())], "the target has no t:r");
    assert_eq!(codes(&build(r_only, r_only, r#", "binding_correlation": {"kind": "same_binding_key", "roles": ["t:nobody"]}"#)), vec![("UNKNOWN_REFERENCE".to_string(), "t:e".to_string())]);

    // A specified occurrence that cannot exist: a dependency edge counts the source's occurrences, an effect edge the target's.
    let nth = |n: u32| format!(r#", "binding_correlation": {{"kind": "occurrence", "ordinal": {n}}}"#);
    assert_eq!(codes(&build(&rep(""), "", &nth(3))), vec![]);
    assert_eq!(codes(&build(&rep(""), "", &nth(4))), vec![("UNKNOWN_REFERENCE".to_string(), "t:e".to_string())]);
    let eff = |n: u32| pack_with(&format!("[{}, {}]", step("s", ""), waiting("w", &rep(""))), &format!("[{}]", edge("e", "invalidates", "s", "w", &nth(n))), two_roles).unwrap();
    assert_eq!(codes(&eff(3)), vec![]);
    assert_eq!(codes(&eff(4)), vec![("UNKNOWN_REFERENCE".to_string(), "t:e".to_string())]);

    // Correlation names occurrences; an edge that acts on a node's urgency or an obligation has none to name.
    let p = pack_with(&format!("[{}, {}]", step("s", ""), step("t", "")), &format!("[{}]", edge("e", "escalates", "s", "t", r#", "urgency_delta": 3, "binding_correlation": "latest""#)), "").unwrap();
    assert_eq!(codes(&p), vec![("INVALID_SCHEMA".to_string(), "t:e".to_string())]);
    let report = OmenDomain::validate_content(&p);
    assert!(!report.valid && report.diagnostics.iter().any(|d| d.message.contains("escalates")), "{report:?}");
}

// ------------------------------------------------------------------------------------ dependency edges, correlated

fn latest_vs_any(correlation: &str) -> Rig {
    let nodes = format!("[{}, {}]", step("s", r#", "repeat": {"max_count": 3, "cooldown_ticks": 1}"#), step("t", ""));
    let edges = format!("[{}]", edge("s_t", "requires", "s", "t", &format!(r#", "source_outcome": "yes"{correlation}"#)));
    let mut rig = Rig::one(pack_with(&nodes, &edges, "").unwrap());
    rig.tick(&[("go:s", t()), ("ans:s", "yes".into())]);
    rig.tick(&[("ans:s", "no".into())]);
    assert_eq!(rig.occs(0, "s").iter().map(|o| o.outcome_id.clone().unwrap()).collect::<Vec<_>>(), vec!["yes", "no"]);
    rig
}

#[test]
fn a_requires_edge_with_latest_reads_only_the_latest_occurrence_and_with_any_reads_all_of_them() {
    // any: s achieved yes once, and that stays true.
    let mut any = latest_vs_any(r#", "binding_correlation": "any""#);
    any.tick(&[("go:s", false.into()), ("go:t", t())]);
    assert_eq!(any.occs(0, "t").len(), 1, "an earlier yes satisfies any");
    // latest: the latest occurrence of s said no, so t stays blocked, and says so.
    let mut latest = latest_vs_any(r#", "binding_correlation": "latest""#);
    let r = latest.tick(&[("go:s", false.into()), ("go:t", t())]);
    assert!(latest.occs(0, "t").is_empty());
    assert_eq!(Rig::reason(&r, &latest.insts[0], "t").as_deref(), Some("DEPENDENCY_BLOCKED"));
    let expl = latest.dom.explain_candidate(&latest.insts[0], "t:t", &latest.w).unwrap();
    assert_eq!((expl.status, expl.reason.as_str()), (omen::CandidateStatus::Blocked, "DEPENDENCY_BLOCKED"));
    // A newer occurrence that says yes lifts it.
    latest.tick(&[("go:s", t()), ("ans:s", "yes".into())]);
    assert_eq!(latest.occs(0, "s").len(), 3);
    assert_eq!(latest.occs(0, "t").len(), 1, "the latest occurrence of s now says yes");
}

#[test]
fn a_requires_edge_with_a_specified_occurrence_reads_that_occurrence_only() {
    let nodes = format!("[{}, {}]", step("s", r#", "repeat": {"max_count": 3, "cooldown_ticks": 1}"#), step("t", ""));
    let edges = format!("[{}]", edge("s_t", "requires", "s", "t", r#", "source_outcome": "yes", "binding_correlation": {"kind": "occurrence", "ordinal": 2}"#));
    for (first, second, runs) in [("yes", "no", 0usize), ("no", "yes", 1)] {
        let mut rig = Rig::one(pack_with(&nodes, &edges, "").unwrap());
        rig.tick(&[("go:t", t()), ("go:s", t()), ("ans:s", first.into())]);
        assert!(rig.occs(0, "t").is_empty(), "after the first occurrence ({first}) there is no second: blocked");
        rig.tick(&[("ans:s", second.into())]);
        rig.tick(&[("go:s", false.into())]);
        assert_eq!(rig.occs(0, "t").len(), runs, "the second occurrence said {second}");
    }
}

fn same_key_rig(correlation: &str) -> Rig {
    let nodes = format!(
        "[{}, {}]",
        step("s", r#", "roles": ["t:r"], "repeat": {"scope": "binding", "key_roles": ["t:r"], "max_count": 1}"#),
        step("t", r#", "roles": ["t:r"]"#)
    );
    let edges = format!("[{}]", edge("s_t", "requires", "s", "t", &format!(r#", "source_outcome": "yes"{correlation}"#)));
    let mut rig = Rig::one(pack_with(&nodes, &edges, ROLE_R).unwrap());
    // a is away: s runs for b.
    rig.w.set_available("person:a", false);
    rig.tick(&[("go:s", t()), ("ans:s", "yes".into())]);
    assert_eq!(rig.occs(0, "s")[0].bindings["t:r"], vec!["person:b"]);
    // Now a is back and b is away: t would be about a. s has not run for a (stopped, so it does not now).
    rig.w.set_available("person:a", true);
    rig.w.set_available("person:b", false);
    rig
}

#[test]
fn a_requires_edge_with_the_same_binding_key_reads_only_the_occurrence_bound_as_the_target_is() {
    // any: s said yes (for b), and t runs for a.
    let mut any = same_key_rig(r#", "binding_correlation": "any""#);
    any.tick(&[("go:s", false.into()), ("go:t", t())]);
    assert_eq!(any.occs(0, "t")[0].bindings["t:r"], vec!["person:a"]);
    // same binding key: s did it for b, not for a: t is blocked for a, and says so.
    let mut keyed = same_key_rig(r#", "binding_correlation": "same_binding_key""#);
    let r = keyed.tick(&[("go:s", false.into()), ("go:t", t())]);
    assert!(keyed.occs(0, "t").is_empty(), "s has not run for person:a");
    assert_eq!(Rig::reason(&r, &keyed.insts[0], "t").as_deref(), Some("DEPENDENCY_BLOCKED"));
    let expl = keyed.dom.explain_candidate(&keyed.insts[0], "t:t", &keyed.w).unwrap();
    assert_eq!((expl.status, expl.reason.as_str()), (omen::CandidateStatus::Blocked, "DEPENDENCY_BLOCKED"), "the explanation reads the same correlation");
    // s runs for a: t is now selected, for a.
    keyed.tick(&[("go:s", t())]);
    assert_eq!(keyed.occs(0, "s").len(), 2);
    assert_eq!(keyed.occs(0, "t").len(), 1);
    assert_eq!(keyed.occs(0, "t")[0].bindings["t:r"], vec!["person:a"]);
}

#[test]
fn an_excludes_edge_with_the_same_binding_key_excludes_only_the_same_binding() {
    let build = |correlation: &str| {
        let nodes = format!("[{}, {}]", waiting("x", r#", "roles": ["t:r"]"#), waiting("y", r#", "roles": ["t:r"]"#));
        let edges = format!(
            "[{}, {}]",
            edge("x_y", "excludes", "x", "y", &format!(r#", "source_outcome": "done"{correlation}"#)),
            edge("y_x", "excludes", "y", "x", &format!(r#", "source_outcome": "done"{correlation}"#))
        );
        Rig::one(pack_with(&nodes, &edges, ROLE_R).unwrap())
    };
    // With the key roles: x runs for a, holding a key that names a.
    let mut rig = build(r#", "binding_correlation": "same_binding_key""#);
    let inst = rig.insts[0].clone();
    rig.tick(&[("go:x", t())]);
    assert_eq!(rig.occs(0, "x")[0].bindings["t:r"], vec!["person:a"]);
    let xid = rig.occs(0, "x")[0].occurrence_id.clone();
    let held: Vec<&String> = rig.dom.reservations.iter().filter(|(_, o)| **o == xid).map(|(k, _)| k).collect();
    assert_eq!(held, vec![&format!("edge:{inst}:t:x_y|t:r=person:a"), &format!("edge:{inst}:t:y_x|t:r=person:a")]);
    // a stays in x; y is about whoever is available: with a away, that is b, a binding x does not hold.
    rig.w.set_available("person:a", false);
    rig.tick(&[("go:y", t())]);
    assert_eq!(rig.occs(0, "y").len(), 1, "y for person:b does not touch x's key for person:a");
    assert_eq!(rig.occs(0, "y")[0].bindings["t:r"], vec!["person:b"]);
    // Without a rule the keys are the edges': y is held back while x is in flight.
    let mut any = build("");
    any.tick(&[("go:x", t())]);
    any.w.set_available("person:a", false);
    let r = any.tick(&[("go:y", t())]);
    assert!(any.occs(0, "y").is_empty());
    assert_eq!(Rig::reason(&r, &any.insts[0], "y").as_deref(), Some("EXCLUSION_RESERVED"));

    // Achieved: x ends with the outcome for a. y for a is excluded by the edge; y for b is not.
    let mut rig = build(r#", "binding_correlation": "same_binding_key""#);
    rig.tick(&[("go:x", t())]);
    rig.answer("cmd:x1", 0, "x", 0, "completed");
    rig.tick(&[("go:x", false.into())]);
    assert_eq!(rig.occs(0, "x")[0].outcome_id.as_deref(), Some("done"));
    let r = rig.tick(&[("go:y", t())]);
    assert!(rig.occs(0, "y").is_empty());
    assert_eq!(Rig::reason(&r, &rig.insts[0], "y").as_deref(), Some("EXCLUDED_BY_EDGE: t:x_y"), "y would be about person:a");
    rig.w.set_available("person:a", false);
    rig.tick(&[]);
    assert_eq!(rig.occs(0, "y").len(), 1, "y about person:b is not excluded by what happened to person:a");
    assert_eq!(rig.occs(0, "y")[0].bindings["t:r"], vec!["person:b"]);
    let mut any = build("");
    any.tick(&[("go:x", t())]);
    any.answer("cmd:x1", 0, "x", 0, "completed");
    any.tick(&[("go:x", false.into())]);
    any.w.set_available("person:a", false);
    let r = any.tick(&[("go:y", t())]);
    assert_eq!(Rig::reason(&r, &any.insts[0], "y").as_deref(), Some("EXCLUDED_BY_EDGE: t:x_y"), "without a rule x's outcome excludes y for anyone");
}

// ------------------------------------------------------------------------------------- effect edges, correlated

/// w is open for person:a (selected first) and for person:b; then s resolves for person:a and the edge acts.
fn effect_rig(edge_kind: &str, correlation: &str, extra_edge: &str) -> Rig {
    let nodes = format!(
        "[{}, {}]",
        waiting("w", r#", "roles": ["t:r"], "repeat": {"max_count": 2, "cooldown_ticks": 1}"#),
        step("s", r#", "roles": ["t:r"]"#)
    );
    let edges = format!("[{}]", edge("s_w", edge_kind, "s", "w", &format!(r#", "source_outcome": "done"{correlation}{extra_edge}"#)));
    let mut rig = Rig::one(pack_with(&nodes, &edges, ROLE_R).unwrap());
    rig.tick(&[("go:w", t())]);
    rig.w.set_available("person:a", false);
    rig.tick(&[]);
    assert_eq!(rig.occs(0, "w").iter().map(|o| o.bindings["t:r"][0].clone()).collect::<Vec<_>>(), vec!["person:a", "person:b"]);
    rig.w.set_available("person:a", true);
    rig.w.set_available("person:b", false);
    rig.tick(&[("go:w", false.into()), ("go:s", t())]);
    assert_eq!(rig.occs(0, "s")[0].bindings["t:r"], vec!["person:a"]);
    rig
}

#[test]
fn an_invalidates_edge_acts_on_the_target_occurrences_its_correlation_names() {
    use OccurrenceStatus::{Active, Invalidated};
    for (correlation, expected) in [
        ("", vec![Invalidated, Invalidated]),
        (r#", "binding_correlation": "any""#, vec![Invalidated, Invalidated]),
        (r#", "binding_correlation": "latest""#, vec![Active, Invalidated]),
        (r#", "binding_correlation": "same_binding_key""#, vec![Invalidated, Active]),
        (r#", "binding_correlation": {"kind": "same_binding_key", "roles": ["t:r"]}"#, vec![Invalidated, Active]),
        (r#", "binding_correlation": {"kind": "occurrence", "ordinal": 1}"#, vec![Invalidated, Active]),
        (r#", "binding_correlation": {"kind": "occurrence", "ordinal": 2}"#, vec![Active, Invalidated]),
    ] {
        let rig = effect_rig("invalidates", correlation, "");
        assert_eq!(rig.statuses(0, "w"), expected, "{correlation:?}");
        // What was invalidated has its request asked to cancel; what was not is untouched.
        for (o, st) in rig.occs(0, "w").iter().zip(&expected) {
            let req = rig.dom.outbox[&o.request_ids[0]].status;
            assert_eq!(req, if *st == Invalidated { RequestStatus::CancelRequested } else { RequestStatus::Pending }, "{correlation:?}");
        }
        assert_eq!(rig.edge_events(0), vec!["t:s_w"], "once, however many occurrences it acted on");
    }
}

#[test]
fn a_suspends_edge_with_a_correlation_suspends_the_occurrences_it_names_and_puts_no_token_on_the_node() {
    use OccurrenceStatus::{Active, Suspended};
    let rig = effect_rig("suspends", r#", "binding_correlation": "latest""#, r#", "token": "t:hold""#);
    assert_eq!(rig.statuses(0, "w"), vec![Active, Suspended]);
    let occs = rig.occs(0, "w");
    assert!(occs[0].suspension_tokens.is_empty());
    assert_eq!(occs[1].suspension_tokens.iter().cloned().collect::<Vec<_>>(), vec!["t:hold"]);
    assert!(rig.dom.instances[&rig.insts[0]].node_suspensions.is_empty(), "a node that is not named whole is not held whole");
    // The edge with no correlation holds the node: its tokens and every open occurrence's.
    let rig = effect_rig("suspends", "", r#", "token": "t:hold""#);
    assert_eq!(rig.statuses(0, "w"), vec![Suspended, Suspended]);
    assert_eq!(rig.dom.instances[&rig.insts[0]].node_suspensions["t:w"].iter().cloned().collect::<Vec<_>>(), vec!["t:hold"]);
}

// ------------------------------------------------------------------------------------------- instance scope

const WHO: &str = r#", "roles": [{"id": "t:who", "mode": "context", "context_key": "who", "entity_type": "individual"}]"#;

/// Two instances of t:g; s can run only in the first (its context role is person:a; the second's, person:b, is away).
fn two(nodes: &str, edges: &str) -> Rig {
    let mut rig = Rig::new(pack_with(nodes, edges, WHO).unwrap(), &[&[("who", "person:a")], &[("who", "person:b")]]);
    rig.w.set_available("person:b", false);
    rig
}

fn s_node() -> String {
    step("s", r#", "roles": ["t:who"]"#)
}

#[test]
fn an_effect_edge_acts_across_instances_only_when_it_declares_the_graph_scope() {
    use OccurrenceStatus::{Active, Invalidated};
    for (scope, in_second) in [("", Active), (r#", "instance_scope": "instance""#, Active), (r#", "instance_scope": "graph""#, Invalidated)] {
        let nodes = format!("[{}, {}, {}]", s_node(), waiting("w", ""), step("z", ""));
        let edges = format!(
            "[{}, {}]",
            edge("s_w", "invalidates", "s", "w", &format!(r#", "source_outcome": "done"{scope}"#)),
            edge("s_z", "escalates", "s", "z", &format!(r#", "source_outcome": "done", "urgency_delta": 7{scope}"#))
        );
        let mut rig = two(&nodes, &edges);
        rig.tick(&[("go:w", t())]);
        assert_eq!((rig.statuses(0, "w"), rig.statuses(1, "w")), (vec![Active], vec![Active]), "{scope}");
        rig.tick(&[("go:s", t())]);
        assert_eq!(rig.occs(0, "s").len(), 1);
        assert!(rig.occs(1, "s").is_empty(), "s cannot run for the instance whose context role is away");
        assert_eq!((rig.statuses(0, "w"), rig.statuses(1, "w")), (vec![Invalidated], vec![in_second]), "{scope:?}");
        let urgency = |i: usize| rig.dom.instances[&rig.insts[i]].urgency_adjustments.get("t:z").copied();
        assert_eq!((urgency(0), urgency(1)), (Some(7), if in_second == Invalidated { Some(7) } else { None }), "{scope:?}");
        // Once per target instance and source occurrence, however many epochs follow.
        let before: Vec<Vec<String>> = (0..2).map(|i| rig.edge_events(i)).collect();
        assert_eq!(before[0].len(), 2);
        assert_eq!(before[1].len(), if in_second == Invalidated { 2 } else { 0 });
        rig.tick(&[]);
        rig.tick(&[("go:s", false.into())]);
        assert_eq!((0..2).map(|i| rig.edge_events(i)).collect::<Vec<_>>(), before, "{scope:?}");
        if in_second == Invalidated {
            let keys = &rig.dom.instances[&rig.insts[1]].processed_edge_keys;
            assert!(keys.contains(&format!("t:s_w|{}|{}", rig.insts[0], rig.occs(0, "s")[0].occurrence_id)), "{keys:?}");
        }
        // The two instances survive a save and restore, with what was processed.
        let cp = rig.dom.export_checkpoint();
        let mut back = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack_with(&nodes, &edges, WHO).unwrap(), &rig.w.capabilities()).unwrap();
        back.restore_checkpoint(&cp).unwrap();
        assert_eq!(back.state_hash(), rig.dom.state_hash());
        back.process_epoch(&rig.w, 10).unwrap();
        rig.dom.process_epoch(&rig.w, 10).unwrap();
        assert_eq!(back.state_hash(), rig.dom.state_hash(), "nothing is processed twice after the restore");
        back.check_invariants().unwrap();
    }
}

#[test]
fn a_requires_edge_reads_other_instances_only_when_it_declares_the_graph_scope() {
    for (scope, runs_in_second) in [("", 0usize), (r#", "instance_scope": "graph""#, 1)] {
        let nodes = format!("[{}, {}]", s_node(), step("t", ""));
        let edges = format!("[{}]", edge("s_t", "requires", "s", "t", &format!(r#", "source_outcome": "done"{scope}"#)));
        let mut rig = two(&nodes, &edges);
        rig.tick(&[("go:t", t())]);
        assert_eq!((rig.occs(0, "t").len(), rig.occs(1, "t").len()), (0, 0), "nothing has run");
        rig.tick(&[("go:s", t())]);
        rig.tick(&[("go:s", false.into())]);
        assert_eq!(rig.occs(0, "t").len(), 1, "the instance where s ran");
        assert_eq!(rig.occs(1, "t").len(), runs_in_second, "the other instance, {scope:?}");
    }
}

#[test]
fn an_excludes_edge_with_the_graph_scope_is_one_key_for_all_the_instances_and_one_achievement_for_all() {
    let nodes = format!("[{}, {}]", waiting("x", ""), waiting("y", ""));
    let build = |scope: &str| {
        let edges = format!(
            "[{}, {}]",
            edge("x_y", "excludes", "x", "y", &format!(r#", "source_outcome": "done"{scope}"#)),
            edge("y_x", "excludes", "y", "x", &format!(r#", "source_outcome": "done"{scope}"#))
        );
        Rig::new(pack_with(&nodes, &edges, "").unwrap(), &[&[], &[]])
    };
    // Instance scope: each instance has its own key, so x in one and y in the other do not meet.
    let mut rig = build("");
    rig.tick(&[("go:x", t())]);
    let r = rig.tick(&[("go:y", t())]);
    assert_eq!((rig.occs(0, "x").len(), rig.occs(1, "x").len(), rig.occs(0, "y").len(), rig.occs(1, "y").len()), (1, 1, 0, 0), "in each instance x holds y back: {r:?}");
    // Graph scope: x in the first instance holds y back in the second, through a key that names no instance.
    let mut rig = build(r#", "instance_scope": "graph""#);
    let r = rig.tick(&[("go:x", t())]);
    assert_eq!((rig.occs(0, "x").len(), rig.occs(1, "x").len()), (1, 0), "one key, one holder: {r:?}");
    assert_eq!(Rig::reason(&r, &rig.insts[1], "x").as_deref(), Some("EXCLUSION_RESERVED"));
    let xid = rig.occs(0, "x")[0].occurrence_id.clone();
    assert_eq!(rig.dom.reservations.get("edge:graph:t:g:t:x_y"), Some(&xid));
    assert_eq!(rig.dom.reservations.get("edge:graph:t:g:t:y_x"), Some(&xid));
    let r = rig.tick(&[("go:y", t())]);
    assert!(rig.occs(0, "y").is_empty() && rig.occs(1, "y").is_empty());
    assert_eq!(Rig::reason(&r, &rig.insts[1], "y").as_deref(), Some("EXCLUSION_RESERVED"));
    // x achieves its outcome in the first instance: y is excluded by the edge in both.
    rig.answer("cmd:x1", 0, "x", 0, "completed");
    rig.tick(&[("go:x", false.into())]);
    assert_eq!(rig.occs(0, "x")[0].outcome_id.as_deref(), Some("done"));
    let r = rig.tick(&[]);
    assert!(rig.occs(0, "y").is_empty() && rig.occs(1, "y").is_empty());
    assert_eq!(Rig::reason(&r, &rig.insts[0], "y").as_deref(), Some("EXCLUDED_BY_EDGE: t:x_y"));
    assert_eq!(Rig::reason(&r, &rig.insts[1], "y").as_deref(), Some("EXCLUDED_BY_EDGE: t:x_y"));
    // The key and what holds it are kept by a checkpoint.
    let mut rig = build(r#", "instance_scope": "graph""#);
    rig.tick(&[("go:x", t())]);
    let cp = rig.dom.export_checkpoint();
    let mut back = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack_with(&nodes, &format!("[{}, {}]", edge("x_y", "excludes", "x", "y", r#", "source_outcome": "done", "instance_scope": "graph""#), edge("y_x", "excludes", "y", "x", r#", "source_outcome": "done", "instance_scope": "graph""#)), "").unwrap(), &rig.w.capabilities()).unwrap();
    back.restore_checkpoint(&cp).unwrap();
    assert_eq!(back.reservations.get("edge:graph:t:g:t:x_y"), Some(&rig.occs(0, "x")[0].occurrence_id));
    back.check_invariants().unwrap();
}
