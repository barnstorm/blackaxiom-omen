//! A role may ask the world to hold whoever fills it (spec 11.2: a narrative reservation does not protect a world
//! entity; the provider's own reservation does). The narrative only asks: each hold and each release is a request
//! in the outbox for the world adapter, made once.

use nexus::{json, Value};
use omen::logic::CondExpr;
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::schema::{RoleDef, RoleHold};
use omen::{ContentPack, DomainConfig, GraphDef, NarrativeEffect, NodeDef, NodeKind, OmenDomain, OutcomeDef};
use std::collections::BTreeMap;

fn pack() -> ContentPack {
    let mut g = GraphDef::new("example:trial", 1);
    g.completion_condition = CondExpr::NodeOutcomeIs { node_id: "example:hearing".into(), outcome_id: "heard".into() };
    let mut witness = RoleDef::dynamic("example:witness", "individual");
    witness.replacement_allowed = true;
    witness.hold = Some(RoleHold { refuses: vec!["core:deactivate_individual".into(), "example:exile".into()], reason: "must testify".into() });
    g.add_role(witness);
    g.add_role(RoleDef::dynamic("example:clerk", "individual"));
    let mut hearing = NodeDef::new("example:hearing", "arc", NodeKind::HostTask);
    hearing.roles = vec!["example:witness".into(), "example:clerk".into()];
    hearing.start_effects = vec![NarrativeEffect::RequestHostTask { task_type: "example:hold_hearing".into(), parameters: Value::map([]) }];
    hearing.outcomes = vec![OutcomeDef { id: "heard".into(), when: CondExpr::RequestResultIs { expected: "completed".into() }, order: Some(1), effects: vec![] }];
    g.add_node(hearing);
    let mut pack = ContentPack::new("example:pack", "1");
    pack.add_graph(g);
    pack
}

fn world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("w");
    for id in ["person:a", "person:b", "person:c"] {
        w.add_entity(id, "individual", true);
    }
    w
}

fn world_requests(d: &OmenDomain) -> Vec<(String, String, Value)> {
    d.read_pending_requests(Some("world")).into_iter().map(|r| (r.request_id, r.action_type, r.parameters)).collect()
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn done(d: &mut OmenDomain, request: &str) {
    d.submit_input(&format!("result:{request}"), "core:record_task_result", None, Value::map([("request_id", request.into()), ("status", "completed".into())])).unwrap();
}

#[test]
fn a_role_with_a_hold_asks_the_world_once_and_gives_the_hold_back_when_the_graph_ends() {
    let w = world();
    let mut d = OmenDomain::create_domain(DomainConfig::new("d", "w", 3), pack(), &w.capabilities()).unwrap();
    let inst = d.instantiate_graph("example:trial", BTreeMap::new(), "i1").unwrap();
    d.process_epoch(&w, 100).unwrap();

    // Only the role that declares a hold is held: one request, naming who, for whom, what is refused and why.
    let reqs = world_requests(&d);
    assert_eq!(reqs.len(), 1, "{reqs:?}");
    let (hold_request, action, p) = reqs[0].clone();
    let witness = d.instances[&inst].bindings["example:witness"].entities[0].clone();
    assert_eq!(action, "core:place_hold");
    assert_eq!((text(&p, "entity"), text(&p, "holder"), text(&p, "reason")), (witness.as_str(), format!("omen:{inst}").as_str(), "must testify"));
    assert_eq!(p.get("refuses"), Some(&json::parse(r#"["core:deactivate_individual","example:exile"]"#).unwrap()));
    assert_eq!(d.holds.len(), 1);
    assert!(json::encode(&d.canonical_state()).contains(text(&p, "id")), "the hold is part of the domain's state");

    // The world's answer is recorded and resolves nothing: the hearing is still waiting for the host.
    done(&mut d, &hold_request);
    d.process_epoch(&w, 100).unwrap();
    assert_eq!(world_requests(&d).len(), 0, "the hold is asked for once");
    assert_eq!(d.instances[&inst].status, omen::InstanceStatus::Running);

    // The hearing ends: the graph resolves and the hold is given back, once.
    let host = d.read_pending_requests(Some("host"));
    done(&mut d, &host[0].request_id);
    d.process_epoch(&w, 100).unwrap();
    assert_eq!(d.instances[&inst].status, omen::InstanceStatus::Resolved);
    let reqs = world_requests(&d);
    assert_eq!(reqs.len(), 1, "{reqs:?}");
    assert_eq!((reqs[0].1.as_str(), text(&reqs[0].2, "hold"), text(&reqs[0].2, "holder")), ("core:release_hold", text(&p, "id"), format!("omen:{inst}").as_str()));
    assert!(d.holds.is_empty());
    d.check_invariants().unwrap();
}

#[test]
fn the_hold_follows_the_role_when_it_is_given_to_someone_else() {
    let w = world();
    let mut d = OmenDomain::create_domain(DomainConfig::new("d", "w", 3), pack(), &w.capabilities()).unwrap();
    let inst = d.instantiate_graph("example:trial", BTreeMap::new(), "i1").unwrap();
    d.process_epoch(&w, 100).unwrap();
    let first = d.instances[&inst].bindings["example:witness"].entities[0].clone();
    for (id, _, _) in world_requests(&d) {
        done(&mut d, &id);
    }
    let other = ["person:a", "person:b", "person:c"].into_iter().find(|p| *p != first && !d.instances[&inst].bindings["example:clerk"].entities.contains(&p.to_string())).unwrap();
    d.submit_input(
        "replace",
        "core:replace_binding",
        None,
        Value::map([("instance_id", inst.as_str().into()), ("role_id", "example:witness".into()), ("entity_id", other.into()), ("cause", "fell ill".into())]),
    )
    .unwrap();
    let reqs = world_requests(&d);
    let named: Vec<(&str, &str)> = reqs.iter().map(|(_, a, p)| (a.as_str(), if a == "core:place_hold" { text(p, "entity") } else { text(p, "hold") })).collect();
    assert_eq!(named.len(), 2, "{named:?}");
    assert!(named.iter().any(|(a, e)| *a == "core:place_hold" && *e == other), "{named:?}");
    assert!(named.iter().any(|(a, h)| *a == "core:release_hold" && h.ends_with(&first)), "{named:?}");
    assert_eq!(d.holds.len(), 1);
}

#[test]
fn a_hold_is_content_and_a_hold_that_refuses_nothing_is_not_accepted() {
    let role = |hold: &str| json::parse(&format!(r#"{{"id":"example:g","version":1,"roles":[{{"id":"example:r","hold":{hold}}}]}}"#)).unwrap();
    let g = omen::load::parse_graph_def("example:g", &role(r#"{"refuses":["*"],"reason":"needed"}"#)).unwrap();
    assert_eq!(g.roles["example:r"].hold, Some(RoleHold { refuses: vec!["*".into()], reason: "needed".into() }));
    assert!(omen::load::parse_graph_def("example:g", &role(r#"{"refuses":[]}"#)).is_err());
    let none = omen::load::parse_graph_def("example:g", &role("null")).unwrap();
    assert_eq!(none.roles["example:r"].hold, None);
}

// A graph keeps its parts by id, and the add_* are map inserts: a second part with an existing id would
// silently replace the first (a node bound to the wrong entity, say). The loader refuses the duplicate while
// both are still visible (found in the sme main-tree review, 2026-12-05; vision had no check).
#[test]
fn a_graph_refuses_two_parts_with_the_same_id() {
    let two_nodes = r#"{"nodes":[{"id":"example:n"},{"id":"example:n"}]}"#;
    let e = omen::load::parse_graph_def("example:g", &json::parse(two_nodes).unwrap()).unwrap_err();
    assert_eq!(e.code, nexus::ErrorCode::InvalidSchema);
    assert!(e.message.contains("example:g") && e.message.contains("two nodes") && e.message.contains("example:n"), "{}", e.message);
    let dup_role = r#"{"roles":[{"id":"example:w","entity":"individual"},{"id":"example:w","entity":"individual"}]}"#;
    let e = omen::load::parse_graph_def("example:g", &json::parse(dup_role).unwrap()).unwrap_err();
    assert_eq!(e.code, nexus::ErrorCode::InvalidSchema);
    assert!(e.message.contains("two roles"), "{}", e.message);
    let distinct = r#"{"nodes":[{"id":"example:n"},{"id":"example:m"}],"edges":[{"id":"example:e1","source":"example:n","target":"example:m","kind":"requires"}]}"#;
    assert!(omen::load::parse_graph_def("example:g", &json::parse(distinct).unwrap()).is_ok(), "distinct ids load");
    let dup_edge = r#"{"nodes":[{"id":"example:n"},{"id":"example:m"}],"edges":[{"id":"example:e","source":"example:n","target":"example:m","kind":"requires"},{"id":"example:e","source":"example:m","target":"example:n","kind":"requires"}]}"#;
    let e = omen::load::parse_graph_def("example:g", &json::parse(dup_edge).unwrap()).unwrap_err();
    assert_eq!(e.code, nexus::ErrorCode::InvalidSchema);
    assert!(e.message.contains("two edges"), "{}", e.message);
}
