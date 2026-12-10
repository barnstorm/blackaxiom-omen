//! A zero-time reaction chain that returns to an equivalent semantic state is detected and suspended (spec 19.2:
//! "Detect repeated equivalent semantic states in a zero-time reaction chain. Suspend the offending chain and record
//! a cycle diagnostic. Intentional recurrence shall require a changed repeat key, a new trigger, or a later tick.";
//! AT-34).

use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, InstanceStatus, OmenDomain};
use std::collections::BTreeMap;

/// Two developments that undo each other: the lamp is lit when it is dark and put out when it is lit. `cooldown`
/// spaces each one's recurrence.
fn pack(cooldown: i64) -> String {
    format!(
        r#"{{"pack_id": "t:pack", "graphs": {{
        "t:lamp": {{
            "nodes": [
                {{"id": "t:light", "repeat": {{"max_count": 100, "cooldown_ticks": {cooldown}}},
                  "eligibility": {{"op": "not", "arg": {{"op": "gate_active", "gate_id": "t:lit"}}}},
                  "outcomes": [{{"id": "lit", "when": {{"op": "lit", "value": "true"}}, "effects": [{{"type": "set_gate", "gate": "t:lit"}}]}}]}},
                {{"id": "t:snuff", "repeat": {{"max_count": 100, "cooldown_ticks": {cooldown}}},
                  "eligibility": {{"op": "gate_active", "gate_id": "t:lit"}},
                  "outcomes": [{{"id": "dark", "when": {{"op": "lit", "value": "true"}}, "effects": [{{"type": "clear_gate", "gate": "t:lit"}}]}}]}}
            ],
            "completion_condition": {{"op": "lit", "value": "false"}}
        }},
        "t:walk": {{
            "nodes": [
                {{"id": "t:step", "roles": ["t:walker"], "repeat": {{"scope": "binding", "key_roles": ["t:walker"]}},
                  "outcomes": [{{"id": "stepped", "when": {{"op": "lit", "value": "true"}}}}]}}
            ],
            "roles": [{{"id": "t:walker", "entity_type": "person", "mode": "dynamic"}}],
            "completion_condition": {{"op": "lit", "value": "false"}}
        }}
    }}}}"#
    )
}

fn domain(cooldown: i64) -> (OmenDomain, ReferenceNarrativeWorld, String, String) {
    let pack = load::content_pack(&nexus::json::parse(&pack(cooldown)).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    for p in ["p:1", "p:2", "p:3"] {
        w.add_entity(p, "person", true);
    }
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let lamp = dom.instantiate_graph("t:lamp", BTreeMap::new(), "cmd:1").unwrap();
    let walk = dom.instantiate_graph("t:walk", BTreeMap::new(), "cmd:2").unwrap();
    (dom, w, lamp, walk)
}

#[test]
fn at34_an_equivalent_zero_time_state_cycle_is_detected_and_its_chain_suspended() {
    let (mut dom, w, lamp, walk) = domain(0);
    dom.process_epoch(&w, 100).unwrap();
    // The lamp went lit, dark, lit, dark: the state after the second "dark" is the state after the first.
    assert_eq!(dom.instances[&lamp].status, InstanceStatus::Suspended);
    let n = dom.instances[&lamp].occurrences.len();
    assert!(n <= 4, "the chain was stopped, not run to its repeat limit: {n} occurrences");
    let cycles: Vec<_> = dom.journal.iter().filter(|e| e.event_type == "diagnostic.cycle_detected").collect();
    assert_eq!(cycles.len(), 1);
    assert_eq!(cycles[0].instance_id, lamp);
    // A suspended chain does not run on in a later epoch at the same tick.
    dom.process_epoch(&w, 100).unwrap();
    assert_eq!(dom.instances[&lamp].occurrences.len(), n);

    // The other instance is not part of the chain and goes on.
    assert_eq!(dom.instances[&walk].status, InstanceStatus::Running);
    assert_eq!(dom.instances[&walk].occurrences.len(), 1);
}

#[test]
fn recurrence_at_a_later_tick_is_not_a_cycle() {
    let (mut dom, mut w, lamp, _) = domain(1);
    for _ in 0..4 {
        dom.process_epoch(&w, 100).unwrap();
        w.advance_tick(1);
    }
    assert_eq!(dom.instances[&lamp].status, InstanceStatus::Running);
    assert!(dom.instances[&lamp].occurrences.len() >= 4);
    assert!(dom.journal.iter().all(|e| e.event_type != "diagnostic.cycle_detected"));
}
