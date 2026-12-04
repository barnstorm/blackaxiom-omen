//! Conditions on membership, quantities and counts are the world's to answer (spec 9.2: institutional membership,
//! resource quantity and aggregate count are predicate families; spec 20: "the world provider" answers queries; AGENTS.md
//! rules 1 to 3: facts belong to whoever fills the world slot, and no operator is added for what a world can say).
//!
//! OMEN asks through the shared query (`nexus::SharedQuery`) with the predicate leaves it has: an attribute of the
//! entity bound to a role (`attr_equals`, `EntityAttr`), a world fact (`fact_equals`, `WorldFact`), what an observer
//! knows (`knows`, `ObserverKnows`). A world that publishes a membership as an attribute and a count as a fact answers
//! a condition on them; nothing in OMEN computes either. What would be an expression operator (an ordered comparison
//! on a quantity or count, a count computed by the narrative, a condition on the event that matched a trigger) is
//! not built: rule 3, and the owner's decision.

use nexus::provider::ProjectionPage;
use nexus::{cap, Frontier, Observer, Provider, Reference, Revision, ServiceDescriptor, SharedQuery, SymbolKind, Tick, Value};
use omen::nexus_world::ProviderView;
use omen::logic::{CondExpr, TriBool};
use omen::provider::WorldView;
use omen::{CandidateStatus, ContentPack, DomainConfig, GraphDef, NodeDef, NodeKind, OmenDomain, OutcomeDef, RoleDef};
use std::collections::{BTreeMap, BTreeSet};

/// A world that is not EDICT: a registry of people, the guild each belongs to, and how many witnesses it has
/// seen. It answers the shared queries and nothing else.
struct Registry {
    tick: Tick,
    member_of: BTreeMap<String, String>,
    witnesses_seen: i64,
    knows_report: BTreeSet<String>,
}

impl Registry {
    fn frontier(&self) -> Frontier {
        Frontier { revision: Revision("r1".into()), cursor: 0, tick: self.tick }
    }
}

impl Provider for Registry {
    fn describe(&self) -> ServiceDescriptor {
        let mut d = ServiceDescriptor::new("registry:world", "registry", "1");
        d.authority_scopes = vec![nexus::ownership::family::FACTS.into()];
        d.capabilities = BTreeSet::from([cap::STATE_QUERY.into(), cap::HISTORY_READ.into()]);
        d
    }
    fn get_frontier(&self, _scope: &str) -> nexus::Result<Frontier> {
        Ok(self.frontier())
    }
    fn query_at(&self, _f: Option<&Frontier>, q: &Value, _o: &Observer) -> nexus::Result<ProjectionPage> {
        let items = match SharedQuery::try_from_value(q)?.expect("a shared query") {
            SharedQuery::EntitiesOfType { entity_type } if entity_type == "individual" => ["person:a", "person:b", "person:c"].iter().map(|id| Value::map([("id", (*id).into()), ("entity_type", "individual".into()), ("available", true.into())])).collect(),
            SharedQuery::EntityAvailable { .. } => vec![Value::map([("available", true.into())])],
            // Membership is the world's: published where the shared query reaches it, as an attribute of the person.
            SharedQuery::EntityAttr { entity_id, key } if key == "example:member_of" => self.member_of.get(&entity_id).map(|g| Value::map([("value", g.as_str().into())])).into_iter().collect(),
            // A count is the world's: published as a fact.
            SharedQuery::WorldFact { predicate, subject: None } if predicate == "example:witnesses_seen" => vec![Value::map([("value", self.witnesses_seen.into())])],
            SharedQuery::ObserverKnows { observer_id, predicate } if predicate == "example:report_location" => vec![Value::map([("knows", self.knows_report.contains(&observer_id).into())])],
            _ => vec![],
        };
        Ok(ProjectionPage { frontier: self.frontier(), items })
    }
    fn read_events(&self, scope: &str, after: nexus::Cursor, through: Option<nexus::Cursor>, _filter: &nexus::EventFilter, _o: &Observer, _limit: usize) -> nexus::Result<nexus::provider::EventPage> {
        assert_eq!(scope, nexus::journal::WORLD, "the mock keeps the world journal");
        Ok(nexus::provider::EventPage { events: Vec::new(), next_cursor: through.unwrap_or(after), frontier: self.frontier() })
    }
}

fn registry() -> Registry {
    Registry {
        tick: 0,
        member_of: BTreeMap::from([("person:a".into(), "example:weavers".into()), ("person:b".into(), "example:miners".into()), ("person:c".into(), "example:weavers".into())]),
        witnesses_seen: 0,
        knows_report: BTreeSet::from(["person:a".into(), "person:b".into(), ("person:c".into())]),
    }
}

/// "Bind a weaver who knows where the report is, once the world has seen two witnesses."
fn pack() -> ContentPack {
    let mut g = GraphDef::new("example:deposition", 1);
    g.completion_condition = CondExpr::Lit(TriBool::False);
    let mut weaver = RoleDef::dynamic("example:witness", "individual");
    weaver.required_fact = Some("example:report_location".into());
    g.add_role(weaver);
    let mut call = NodeDef::new("example:call_witness", "arc", NodeKind::Narrative);
    call.roles = vec!["example:witness".into()];
    call.eligibility = CondExpr::All(vec![
        CondExpr::EntityAttrEquals { role: "example:witness".into(), key: "example:member_of".into(), value: "example:weavers".into() },
        CondExpr::WorldFactEquals { key: "example:witnesses_seen".into(), value: 2.into() },
    ]);
    call.outcomes = vec![OutcomeDef { id: "called".into(), when: CondExpr::Lit(TriBool::True), order: Some(1), effects: vec![] }];
    g.add_node(call);
    let mut pack = ContentPack::new("example:deposition_pack", "1");
    pack.add_graph(g);
    pack
}

#[test]
fn membership_and_count_conditions_are_answered_by_the_world_through_the_shared_query() {
    let world = registry();
    let view = ProviderView::new(&world, Observer::unrestricted("omen"));
    // The questions go to the world as the shared queries; the world's answers are the truth of it.
    assert_eq!(view.entity_attr("person:a", "example:member_of"), Some("example:weavers".into()));
    assert_eq!(view.fact("example:witnesses_seen"), Some(0.into()));

    let content = pack();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "registry:world", 1), content, &view.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:deposition", BTreeMap::new(), "i1").unwrap();

    // One witness seen: the count is not two. Blocked, and the leaf says which world value said so.
    let c = dom.explain_candidate(&inst, "example:call_witness", &view).unwrap();
    assert_eq!(c.status, CandidateStatus::Blocked);
    assert!(c.eval.leaves.iter().any(|l| l.predicate == "fact(example:witnesses_seen)" && l.value == TriBool::False), "{:?}", c.eval.leaves);
    // The binding would be a weaver who knows the report: the membership is the world's attribute, the knowledge the world's answer.
    assert_eq!(c.bindings["example:witness"], vec!["person:a".to_string()]);
    assert_eq!(dom.process_epoch(&view, 10).unwrap().occurrences_selected, 0);

    // Two witnesses seen: the same condition, the world's new answer, eligible and selected.
    let world = Registry { witnesses_seen: 2, ..registry() };
    let view = ProviderView::new(&world, Observer::unrestricted("omen"));
    assert_eq!(dom.explain_candidate(&inst, "example:call_witness", &view).unwrap().status, CandidateStatus::Eligible);
    assert_eq!(dom.process_epoch(&view, 10).unwrap().occurrences_selected, 1);
    assert_eq!(dom.instances[&inst].bindings["example:witness"].entities, vec!["person:a".to_string()], "the first weaver in id order");

    // Only miners left: membership is still the world's word, and it says none of them is a weaver.
    let world = Registry { member_of: BTreeMap::from([("person:a".into(), "example:miners".into()), ("person:b".into(), "example:miners".into()), ("person:c".into(), "example:miners".into())]), witnesses_seen: 2, ..registry() };
    let view = ProviderView::new(&world, Observer::unrestricted("omen"));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "registry:world", 1), pack(), &view.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:deposition", BTreeMap::new(), "i1").unwrap();
    let c = dom.explain_candidate(&inst, "example:call_witness", &view).unwrap();
    assert_eq!(c.status, CandidateStatus::Blocked);
    assert!(c.eval.leaves.iter().any(|l| l.predicate == "attr(example:witness.example:member_of)" && l.value == TriBool::False), "{:?}", c.eval.leaves);
}

#[test]
fn the_names_a_world_predicate_condition_uses_are_the_vocabulary_s() {
    // The membership attribute and the count predicate are shared names: listed with their kind and owner for the
    // vocabulary check (NEXUS 15), never defined by OMEN.
    let pack = pack();
    let uses: Vec<(String, String)> = pack.references().iter().map(|r| (r.kind.as_str().to_string(), r.id.clone())).collect();
    assert_eq!(
        uses,
        vec![
            ("entity_type".to_string(), "individual".to_string()),
            ("predicate".to_string(), "example:report_location".to_string()),
            ("attribute".to_string(), "example:member_of".to_string()),
            ("predicate".to_string(), "example:witnesses_seen".to_string()),
            ("observer_policy".to_string(), "public".to_string()),
        ]
    );
    let v = omen::builtin_vocabulary();
    assert!(v.get(SymbolKind::Attribute, "example:member_of").is_none(), "the world defines it, not OMEN");
    assert!(Reference::new(SymbolKind::Attribute, "example:member_of", "graphs/example:deposition/nodes/example:call_witness").to_value().get("kind").and_then(Value::as_str) == Some("attribute"));
}

#[test]
fn what_would_be_an_operator_is_not_built_and_is_refused_as_content() {
    // An ordered comparison on a quantity or count, a count the narrative computes, a condition on the event that
    // matched: each is an expression operator (rule 3; D4 freezes the condition operators). The loader refuses them
    // as unknown ops, so no content can depend on one while the owner has not ruled.
    for op in [
        r#"{"op":"attr_at_least","role":"example:witness","key":"example:grain_held","value":5}"#,
        r#"{"op":"fact_at_least","key":"example:witnesses_seen","value":2}"#,
        r#"{"op":"count_at_least","event_type":"example:report_seen","value":3}"#,
        r#"{"op":"event_payload_equals","key":"by","value":"patrol"}"#,
        r#"{"op":"matched_event_from","role":"example:witness"}"#,
    ] {
        let doc = nexus::json::parse(&format!(r#"{{"nodes":[{{"id":"example:n","eligibility":{op}}}]}}"#)).unwrap();
        let e = omen::load::parse_graph_def("example:g", &doc).unwrap_err();
        assert_eq!(e.code, nexus::ErrorCode::InvalidSchema, "{op}");
        assert!(e.message.contains("unknown condition op"), "{op}: {}", e.message);
    }
    // What exists: equality on an attribute and a fact, "at least" on a relationship dimension, and the time
    // window of an event type. Each is a question to the world or a reading of narrative state.
    let ops: Vec<String> = ["attr_equals", "fact_equals", "relationship_at_least", "knows", "event_within", "event_occurred"].iter().map(|op| {
        let expr = match *op {
            "attr_equals" => r#"{"op":"attr_equals","role":"r","key":"k","value":1}"#,
            "fact_equals" => r#"{"op":"fact_equals","key":"k","value":1}"#,
            "relationship_at_least" => r#"{"op":"relationship_at_least","source":"r","target":"t","dimension":"d","value":1}"#,
            "knows" => r#"{"op":"knows","observer":"r","fact":"f"}"#,
            "event_within" => r#"{"op":"event_within","event_type":"e","ticks":1}"#,
            _ => r#"{"op":"event_occurred","event_type":"e"}"#,
        };
        omen::load::parse_cond(&nexus::json::parse(expr).unwrap()).map(|_| op.to_string()).unwrap()
    }).collect();
    assert_eq!(ops, ["attr_equals", "fact_equals", "relationship_at_least", "knows", "event_within", "event_occurred"]);
}
