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

#[test]
fn om_r01_t2_graph_permitted_partial_binding_search_uses_valid_assignment_and_refuses_otherwise() {
    const PERMITTED_PACK: &str = r#"{"pack_id": "t:partial", "graphs": {"t:g": {
        "allow_partial_binding_search": true,
        "roles": [
            {"id": "t:fixed_other", "entity_type": "person", "mode": "fixed", "entity": "p:1"},
            {"id": "t:guest", "entity_type": "person", "mode": "dynamic", "distinct_from": ["t:fixed_other"], "required_fact": "t:invited"}
        ],
        "nodes": [{"id": "t:visit", "roles": ["t:fixed_other", "t:guest"],
                   "outcomes": [{"id": "came", "when": {"op": "lit", "value": "true"}}]}],
        "completion_condition": {"op": "lit", "value": "false"}
    }}}"#;

    // 1. Default graph (allow_partial_binding_search omitted = false): even when p:1 is eligible within the limit,
    //    hitting max_binding_search (2 of 4 entities) defers with BINDING_SEARCH_LIMIT!
    let (mut dom_refuse, w_refuse, inst_refuse) = domain(2, &[("p:1", true), ("p:2", true), ("p:3", true), ("p:4", true)]);
    let ex_refuse = dom_refuse.explain_candidate(&inst_refuse, "t:visit", &w_refuse).unwrap();
    assert_eq!(ex_refuse.status, CandidateStatus::Unknown);
    assert_eq!(ex_refuse.reason, "BINDING_SEARCH_LIMIT");
    assert!(!ex_refuse.search_complete);
    let r_refuse = dom_refuse.process_epoch(&w_refuse, 10).unwrap();
    assert_eq!(r_refuse.occurrences_selected, 0);
    assert_eq!(r_refuse.deferred, vec![(inst_refuse, "t:visit".to_string(), "BINDING_SEARCH_LIMIT".to_string())]);

    // 2. Graph permits partial binding search AND a demonstrably valid candidate (p:2: available, distinct from p:1,
    //    knows t:invited) is found before hitting the limit (2 of 4 entities):
    //    explain_candidate returns Eligible with search_complete: false, and process_epoch selects p:2!
    let pack = load::content_pack(&nexus::json::parse(PERMITTED_PACK).unwrap()).unwrap();
    assert!(pack.graphs["t:g"].allow_partial_binding_search);
    let mut w = ReferenceNarrativeWorld::new("w");
    for (p, avail, invited) in [("p:1", true, true), ("p:2", true, true), ("p:3", true, true), ("p:4", true, true)] {
        w.add_entity(p, "person", avail);
        w.set_belief(p, "t:invited", invited);
    }
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.max_binding_search = 2; // examines p:1 (rejected DISTINCT_FROM) and p:2 (eligible!), then cuts short at p:3
    let mut dom = OmenDomain::create_domain(cfg, pack.clone(), &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();

    let ex = dom.explain_candidate(&inst, "t:visit", &w).unwrap();
    assert_eq!(ex.status, CandidateStatus::Eligible);
    assert!(!ex.search_complete, "partial search must still report search_complete = false");
    assert_eq!(ex.bindings.get("t:guest"), Some(&vec!["p:2".to_string()]));

    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 1);
    assert_eq!(dom.instances[&inst].bindings["t:guest"].entities, vec!["p:2".to_string()]);
    dom.check_invariants().unwrap();

    // 3. Even when the graph permits partial binding search, if NO valid candidate was found before hitting the limit,
    //    the engine MUST defer with BINDING_SEARCH_LIMIT (never use an invalid candidate!).
    let mut w_none = ReferenceNarrativeWorld::new("w");
    w_none.add_entity("p:1", "person", true);
    w_none.add_entity("p:2", "person", true); // lacks t:invited!
    w_none.add_entity("p:3", "person", true);
    w_none.set_belief("p:3", "t:invited", true); // past limit of 2!
    let mut cfg2 = DomainConfig::new("d", "w", 1);
    cfg2.max_binding_search = 2;
    let mut dom2 = OmenDomain::create_domain(cfg2, pack, &w_none.capabilities()).unwrap();
    let inst2 = dom2.instantiate_graph("t:g", BTreeMap::new(), "cmd:1").unwrap();
    let ex2 = dom2.explain_candidate(&inst2, "t:visit", &w_none).unwrap();
    assert_eq!(ex2.status, CandidateStatus::Unknown);
    assert_eq!(ex2.reason, "BINDING_SEARCH_LIMIT");
    assert!(!ex2.search_complete);
    let r2 = dom2.process_epoch(&w_none, 10).unwrap();
    assert_eq!(r2.occurrences_selected, 0);
    assert_eq!(r2.deferred, vec![(inst2, "t:visit".to_string(), "BINDING_SEARCH_LIMIT".to_string())]);
}
