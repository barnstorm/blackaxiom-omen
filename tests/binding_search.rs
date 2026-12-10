//! The binding search is bounded and a partial search does not establish impossibility (spec 11: "If the limit
//! prevents a complete search, return `BINDING_SEARCH_LIMIT` and report whether the result is complete. A partial
//! search shall not establish impossibility."; AT-12).

use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, CandidateStatus, DomainConfig, OmenDomain};
use std::collections::BTreeMap;

const PACK: &str = r#"{"pack_id": "t:pack", "graphs": {"t:g": {
    "roles": [{"id": "t:guest", "entity_type": "person", "mode": "dynamic"}],
    "nodes": [{"id": "t:visit", "roles": ["t:guest"], "outcomes": [{"id": "came", "when": {"op": "lit", "value": "true"}}]}],
    "completion_condition": {"op": "lit", "value": "false"}
}}}"#;

fn domain(limit: usize, people: &[(&str, bool)]) -> (OmenDomain, ReferenceNarrativeWorld, String) {
    let pack = load::content_pack(&nexus::json::parse(PACK).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    for (p, available) in people {
        w.add_entity(p, "person", *available);
    }
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.max_binding_search = limit;
    let mut dom = OmenDomain::create_domain(cfg, pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    (dom, w, inst)
}

#[test]
fn at12_a_search_the_limit_cut_short_is_reported_as_incomplete_not_as_impossible() {
    // Two unavailable people come first in id order; the one who could come is past the limit.
    let (mut dom, w, inst) = domain(2, &[("p:1", false), ("p:2", false), ("p:3", true)]);
    let e = dom.explain_candidate(&inst, "t:visit", &w).unwrap();
    assert_eq!(e.status, CandidateStatus::Unknown, "not proven unavailable: {}", e.reason);
    assert_eq!(e.reason, "BINDING_SEARCH_LIMIT");
    assert!(!e.search_complete);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 0, "a partial search's assignment is not used");
    assert_eq!(r.deferred, vec![(inst.clone(), "t:visit".to_string(), "BINDING_SEARCH_LIMIT".to_string())]);

    // A complete search that finds no one is impossibility, and says the search was complete.
    let (mut dom, w, inst) = domain(10, &[("p:1", false), ("p:2", false)]);
    let e = dom.explain_candidate(&inst, "t:visit", &w).unwrap();
    assert_eq!(e.status, CandidateStatus::Unavailable);
    assert!(e.search_complete);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert!(r.deferred[0].2.starts_with("BINDING_UNAVAILABLE"), "{:?}", r.deferred);

    // With room to finish the search the same world binds the third.
    let (mut dom, w, inst) = domain(3, &[("p:1", false), ("p:2", false), ("p:3", true)]);
    assert!(dom.explain_candidate(&inst, "t:visit", &w).unwrap().search_complete);
    assert_eq!(dom.process_epoch(&w, 10).unwrap().occurrences_selected, 1);
    assert_eq!(dom.instances[&inst].bindings["t:guest"].entities, vec!["p:3".to_string()]);
}
