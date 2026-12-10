//! Unauthorized queries and traces do not disclose restricted facts (spec 8: "visibility_policy | Observer and
//! audience access controls"; AT-31). A node's visibility covers what it did: its occurrence, its bindings, its
//! requests, the assertions and obligations it made and every journal record about them.

use nexus::{json, Cursor, EventFilter, ErrorCode, Observer, Provider, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, OmenDomain};
use std::collections::BTreeMap;

const PACK: &str = r#"{"pack_id": "t:pack", "graphs": {"t:g": {
    "roles": [{"id": "t:host", "entity_type": "person", "mode": "dynamic"},
              {"id": "t:traitor", "entity_type": "spy", "mode": "dynamic"}],
    "nodes": [
        {"id": "t:dinner", "roles": ["t:host"], "outcomes": [{"id": "served", "when": {"op": "lit", "value": "true"},
            "effects": [{"type": "establish_assertion", "proposition": "t:dinner_was_served"}]}]},
        {"id": "t:betrayal", "visibility_policy": "gm", "roles": ["t:traitor"], "kind": "world_action",
            "start_effects": [{"type": "request_world_action", "action": "t:poison", "parameters": {"dish": "t:soup"}}],
            "outcomes": [{"id": "poisoned", "when": {"op": "request_result_is", "value": "completed"},
                "effects": [{"type": "establish_assertion", "proposition": "t:the_soup_is_poisoned"}]}]}
    ],
    "obligations": [{"id": "t:hide_the_vial", "open_on": "t:betrayal", "permitted_dispositions": ["hidden"]}],
    "completion_condition": {"op": "lit", "value": "false"}
}}}"#;

/// Anything that names the secret part of the story.
const SECRETS: [&str; 6] = ["t:betrayal", "t:traitor", "t:poison", "t:the_soup_is_poisoned", "t:hide_the_vial", "spy:eve"];

fn run() -> (OmenDomain, ReferenceNarrativeWorld, String) {
    let pack = load::content_pack(&json::parse(PACK).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    w.add_entity("p:ann", "person", true);
    w.add_entity("spy:eve", "spy", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    dom.process_epoch(&w, 10).unwrap();
    let req = dom.read_pending_requests(Some("world"))[0].request_id.clone();
    dom.submit_input("cmd:r", "core:record_task_result", None, Value::map([("request_id", req.as_str().into()), ("status", "completed".into())])).unwrap();
    (dom, w, inst)
}

fn leaks(text: &str) -> Vec<&'static str> {
    SECRETS.iter().copied().filter(|s| text.contains(s)).collect()
}

#[test]
fn at31_unauthorized_queries_and_traces_do_not_disclose_restricted_facts() {
    let (dom, w, inst) = run();
    let player = Observer::scoped("player", &[]);
    let gm = Observer::scoped("gm", &["gm"]);

    // A query through the contract.
    let as_player = json::encode(&Value::List(dom.query_at(None, &Value::map([]), &player).unwrap().items));
    assert_eq!(leaks(&as_player), Vec::<&str>::new(), "{as_player}");
    assert!(as_player.contains("t:dinner_was_served"), "what the observer may read is there");
    let as_gm = json::encode(&Value::List(dom.query_at(None, &Value::map([]), &gm).unwrap().items));
    assert_eq!(leaks(&as_gm).len(), SECRETS.len(), "{as_gm}");

    // The journal, by the domain's reader and through the contract.
    let history = dom.read_history(0, 1000, &player).unwrap();
    let text = json::encode(&Value::List(history.iter().map(|e| Value::map([("type", e.event_type.as_str().into()), ("node", e.node_id.as_deref().map_or(Value::Null, Value::from)), ("payload", e.payload.clone())])).collect()));
    assert_eq!(leaks(&text), Vec::<&str>::new(), "{text}");
    let page = dom.read_events(nexus::journal::NARRATIVE, 0 as Cursor, None, &EventFilter::default(), &player, 1000).unwrap();
    let text = json::encode(&Value::List(page.events.iter().map(|e| e.payload.clone()).collect()));
    assert_eq!(leaks(&text), Vec::<&str>::new(), "{text}");
    assert!(dom.read_history(0, 1000, &gm).unwrap().len() > history.len());

    // Traces: the candidate explanation and the selection explanation.
    assert_eq!(dom.explain_candidate_as(&inst, "t:betrayal", &w, &player).unwrap_err().code, ErrorCode::NotAuthorised);
    assert!(dom.explain_candidate_as(&inst, "t:betrayal", &w, &gm).is_ok());
    assert!(dom.explain_candidate_as(&inst, "t:dinner", &w, &player).is_ok());
    let secret = dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:betrayal").unwrap().occurrence_id.clone();
    let open = dom.instances[&inst].occurrences.values().find(|o| o.node_id == "t:dinner").unwrap().occurrence_id.clone();
    assert!(dom.explain_selection_as(&secret, &player).is_none());
    assert!(dom.explain_selection_as(&secret, &gm).is_some());
    assert!(dom.explain_selection_as(&open, &player).is_some());
}
