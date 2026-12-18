//! What the loader reads of a role and a node, and that what it reads acts at run time (spec 8, 11, 11.1, 12.2,
//! 25.1 step 3). Every graph here is loaded from data, as a host or SCRIBE's export gives it.

use nexus::{json, ErrorCode, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, ContentPack, DomainConfig, OmenDomain, RoleMode};
use std::collections::BTreeMap;

fn pack(graph: &str) -> nexus::Result<ContentPack> {
    let text = format!(r#"{{"pack_id": "t:pack", "graphs": {{"t:g": {graph}}}}}"#);
    load::content_pack(&json::parse(&text).expect("test JSON parses"))
}

fn world(people: &[(&str, bool)]) -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("w");
    for (id, available) in people {
        w.add_entity(id, "person", *available);
    }
    w
}

fn domain(p: ContentPack, w: &ReferenceNarrativeWorld) -> OmenDomain {
    OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).expect("the pack is valid")
}

fn start(dom: &mut OmenDomain) -> String {
    dom.instantiate_graph("t:g", BTreeMap::new(), "cmd:start").unwrap()
}

/// The entities bound to `role` in the occurrence of `node`.
fn bound(dom: &OmenDomain, inst: &str, node: &str, role: &str) -> Option<Vec<String>> {
    dom.instances[inst].occurrences.values().find(|o| o.node_id == node).map(|o| o.bindings.get(role).cloned().unwrap_or_default())
}

fn deferred<'a>(r: &'a omen::EpochResult, node: &str) -> Option<&'a str> {
    r.deferred.iter().find(|(_, n, _)| n == node).map(|(_, _, why)| why.as_str())
}

fn s(x: &str) -> Value {
    x.into()
}

#[test]
fn a_role_mode_the_loader_does_not_know_is_refused_and_each_known_mode_is_read() {
    let role = |mode: &str| format!(r#"{{"roles": [{{"id": "t:r", "entity_type": "person", "mode": "{mode}", "entity": "p:1", "context_key": "who", "from_node": "t:n", "from_role": "t:r"}}], "nodes": [{{"id": "t:n", "roles": ["t:r"]}}]}}"#);
    let err = pack(&role("dynamc")).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidSchema, "an unknown mode is not silently dynamic: {}", err.message);
    assert!(err.message.contains("dynamc"), "the error names the mode: {}", err.message);

    let mode = |m: &str| pack(&role(m)).unwrap().graphs["t:g"].roles["t:r"].mode.clone();
    assert_eq!(mode("dynamic"), RoleMode::Dynamic);
    assert_eq!(mode("fixed"), RoleMode::Fixed("p:1".into()));
    assert_eq!(mode("context"), RoleMode::Context("who".into()));
    assert_eq!(mode("collective"), RoleMode::Collective);
    assert_eq!(mode("inherited"), RoleMode::Inherited { from_node: "t:n".into(), role_id: "t:r".into() });

    // An inherited role names the node and the role it inherits from.
    let missing = pack(r#"{"roles": [{"id": "t:r", "mode": "inherited", "from_role": "t:r"}], "nodes": []}"#).unwrap_err();
    assert_eq!(missing.code, ErrorCode::InvalidSchema, "{}", missing.message);
    let missing = pack(r#"{"roles": [{"id": "t:r", "mode": "inherited", "from_node": "t:n"}], "nodes": []}"#).unwrap_err();
    assert_eq!(missing.code, ErrorCode::InvalidSchema, "{}", missing.message);

    // What it names must exist: the validator refuses an unknown node or role and activation with it (spec 25.1 step 2).
    let p = pack(r#"{"roles": [{"id": "t:r", "entity_type": "person"}, {"id": "t:later", "mode": "inherited", "from_node": "t:nowhere", "from_role": "t:nobody"}], "nodes": [{"id": "t:n", "roles": ["t:r"]}]}"#).unwrap();
    let report = OmenDomain::validate_content(&p);
    assert!(!report.valid);
    let unknown: Vec<&str> = report.diagnostics.iter().filter(|d| d.code == "UNKNOWN_REFERENCE").map(|d| d.definition_id.as_str()).collect();
    assert_eq!(unknown, vec!["t:later", "t:later"], "{:?}", report.diagnostics);
}

#[test]
fn an_inherited_role_loaded_from_data_binds_whom_the_latest_occurrence_of_the_named_node_bound() {
    let p = pack(
        r#"{
        "roles": [
            {"id": "t:witness", "entity_type": "person", "mode": "dynamic"},
            {"id": "t:same_witness", "entity_type": "person", "mode": "inherited", "from_node": "t:interview", "from_role": "t:witness"}
        ],
        "nodes": [
            {"id": "t:zz_filler_1", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:zz_filler_2", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:zz_filler_3", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:zz_filler_4", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:zz_filler_5", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:zz_filler_6", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:zz_filler_7", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:zz_filler_8", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:zz_filler_9", "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:interview", "roles": ["t:witness"], "repeat": {"max_count": 3, "cooldown_ticks": 1},
             "eligibility": {"op": "not", "arg": {"op": "tick_at_least", "tick": 2}},
             "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]},
            {"id": "t:follow_up", "roles": ["t:same_witness"], "eligibility": {"op": "tick_at_least", "tick": 2},
             "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}
        ],
        "completion_condition": {"op": "lit", "value": "false"}
    }"#,
    )
    .unwrap();
    let mut w = world(&[("p:a", true), ("p:b", true)]);
    let mut dom = domain(p, &w);
    let inst = start(&mut dom);
    // Tick 0: the first interview binds p:a; nine fillers take occurrence ids up to two digits. The follow-up has
    // nothing to inherit yet (and is not eligible).
    dom.process_epoch(&w, 64).unwrap();
    assert_eq!(dom.instances[&inst].occurrences.values().filter(|o| o.node_id.starts_with("t:zz_filler")).count(), 9);
    // Tick 1: p:a is gone, so the second interview binds p:b. Its occurrence id has two digits and sorts before the
    // first's as text.
    w.set_available("p:a", false);
    w.advance_tick(1);
    dom.process_epoch(&w, 64).unwrap();
    let mut interviews: Vec<_> = dom.instances[&inst].occurrences.values().filter(|o| o.node_id == "t:interview").collect();
    interviews.sort_by_key(|o| o.selected_tick);
    let who: Vec<Vec<String>> = interviews.iter().map(|o| o.bindings["t:witness"].clone()).collect();
    assert_eq!(who, vec![vec!["p:a".to_string()], vec!["p:b".to_string()]]);
    assert!(interviews[1].occurrence_id.as_str() < interviews[0].occurrence_id.as_str(), "the fixture puts the latest occurrence first in id order");
    // Tick 2: p:a is back; the follow-up inherits whom the latest interview bound, p:b.
    w.set_available("p:a", true);
    w.advance_tick(1);
    dom.process_epoch(&w, 64).unwrap();
    assert_eq!(bound(&dom, &inst, "t:follow_up", "t:same_witness"), Some(vec!["p:b".to_string()]));
}

#[test]
fn cardinality_and_distinctness_loaded_from_data_bind_a_bounded_distinct_set() {
    let graph = |min: i64, max: i64| {
        format!(
            r#"{{
        "roles": [
            {{"id": "t:crew", "entity_type": "person", "mode": "collective", "min_cardinality": {min}, "max_cardinality": {max}, "distinct_from": ["t:leader"]}},
            {{"id": "t:leader", "entity_type": "person", "mode": "dynamic"}},
            {{"id": "t:deputy", "entity_type": "person", "mode": "dynamic", "distinct_from": ["t:crew", "t:leader"]}}
        ],
        "nodes": [
            {{"id": "t:muster", "roles": ["t:crew", "t:leader", "t:deputy"],
              "outcomes": [{{"id": "done", "when": {{"op": "lit", "value": "true"}}}}]}}
        ]
    }}"#
        )
    };
    let p = pack(&graph(2, 3)).unwrap();
    let r = &p.graphs["t:g"].roles["t:crew"];
    assert_eq!((r.min_cardinality, r.max_cardinality, r.distinct_from.clone()), (2, 3, vec!["t:leader".to_string()]));

    // Six people: the crew is resolved first and takes three (its maximum) in id order; the leader, declared after
    // it but named in its distinct_from, is not one of them; the deputy is neither (spec 11.1 step 5).
    let w = world(&[("p:1", true), ("p:2", true), ("p:3", true), ("p:4", true), ("p:5", true), ("p:6", true)]);
    let mut dom = domain(p, &w);
    let inst = start(&mut dom);
    dom.process_epoch(&w, 10).unwrap();
    let crew = bound(&dom, &inst, "t:muster", "t:crew").unwrap();
    let leader = bound(&dom, &inst, "t:muster", "t:leader").unwrap();
    let deputy = bound(&dom, &inst, "t:muster", "t:deputy").unwrap();
    assert_eq!(crew, vec!["p:1", "p:2", "p:3"]);
    assert_eq!(leader, vec!["p:4"]);
    assert_eq!(deputy, vec!["p:5"]);

    // Three people: a crew of two and a leader leave nobody for the deputy: no binding, and the reason says so.
    let w = world(&[("p:1", true), ("p:2", true), ("p:3", true)]);
    let mut dom = domain(pack(&graph(2, 2)).unwrap(), &w);
    let inst = start(&mut dom);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 0);
    assert!(deferred(&r, "t:muster").unwrap().starts_with("BINDING_UNAVAILABLE"), "{r:?}");
    assert!(dom.instances[&inst].occurrences.is_empty());

    // Cardinality is checked at load: a minimum above the maximum, or a maximum of none.
    for (min, max) in [(3, 2), (0, 0), (-1, 2)] {
        let err = pack(&graph(min, max)).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidSchema, "{min}..{max}: {}", err.message);
    }
    // A role named in distinct_from that the graph does not have is an unknown reference (spec 25.1 step 2).
    let p = pack(r#"{"roles": [{"id": "t:a", "entity_type": "person", "distinct_from": ["t:ghost"]}], "nodes": [{"id": "t:n", "roles": ["t:a"]}]}"#).unwrap();
    let report = OmenDomain::validate_content(&p);
    assert!(report.diagnostics.iter().any(|d| d.code == "UNKNOWN_REFERENCE" && d.definition_id == "t:a" && d.message.contains("t:ghost")), "{:?}", report.diagnostics);
    assert!(!report.valid);
}

#[test]
fn a_fixed_role_and_a_context_role_that_must_be_distinct_are_not_bound_to_one_entity() {
    let p = pack(
        r#"{
        "roles": [
            {"id": "t:judge", "entity_type": "person", "mode": "fixed", "entity": "p:1"},
            {"id": "t:accused", "entity_type": "person", "mode": "context", "context_key": "accused", "distinct_from": ["t:judge"]}
        ],
        "nodes": [{"id": "t:trial", "roles": ["t:judge", "t:accused"], "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]}]
    }"#,
    )
    .unwrap();
    let w = world(&[("p:1", true), ("p:2", true)]);
    let mut dom = domain(p, &w);
    let same = dom.instantiate_graph("t:g", BTreeMap::from([("accused".into(), s("p:1"))]), "cmd:1").unwrap();
    let other = dom.instantiate_graph("t:g", BTreeMap::from([("accused".into(), s("p:2"))]), "cmd:2").unwrap();
    let r = dom.process_epoch(&w, 10).unwrap();
    assert!(dom.instances[&same].occurrences.is_empty());
    assert!(r.deferred.iter().any(|(i, n, why)| *i == same && n == "t:trial" && why.contains("DISTINCT_FROM")), "{r:?}");
    assert_eq!(bound(&dom, &other, "t:trial", "t:accused"), Some(vec!["p:2".to_string()]));
}

#[test]
fn require_available_loaded_from_data_decides_whether_an_unavailable_entity_is_bound() {
    let graph = |require: &str| {
        format!(
            r#"{{"roles": [{{"id": "t:keeper", "entity_type": "person", "mode": "fixed", "entity": "p:1"{require}}}],
             "nodes": [{{"id": "t:n", "roles": ["t:keeper"], "outcomes": [{{"id": "done", "when": {{"op": "lit", "value": "true"}}}}]}}]}}"#
        )
    };
    let w = world(&[("p:1", false)]);
    // The default requires the entity to be available.
    let mut dom = domain(pack(&graph("")).unwrap(), &w);
    let inst = start(&mut dom);
    let r = dom.process_epoch(&w, 10).unwrap();
    assert_eq!(r.occurrences_selected, 0);
    assert!(deferred(&r, "t:n").unwrap().starts_with("BINDING_UNAVAILABLE"));
    assert!(dom.instances[&inst].occurrences.is_empty());
    // Declared false, the unavailable keeper is bound.
    let p = pack(&graph(r#", "require_available": false"#)).unwrap();
    assert!(!p.graphs["t:g"].roles["t:keeper"].require_available);
    let mut dom = domain(p, &w);
    let inst = start(&mut dom);
    assert_eq!(dom.process_epoch(&w, 10).unwrap().occurrences_selected, 1);
    assert_eq!(bound(&dom, &inst, "t:n", "t:keeper"), Some(vec!["p:1".to_string()]));
    // A value that is not a boolean is not content.
    assert_eq!(pack(&graph(r#", "require_available": "no""#)).unwrap_err().code, ErrorCode::InvalidSchema);
}

#[test]
fn replacement_allowed_loaded_from_data_decides_whether_a_role_may_be_given_to_another() {
    let graph = |allowed: &str| {
        format!(
            r#"{{"roles": [{{"id": "t:heir", "entity_type": "person", "mode": "dynamic"{allowed}}}],
             "nodes": [{{"id": "t:n", "roles": ["t:heir"]}}], "completion_condition": {{"op": "lit", "value": "false"}}}}"#
        )
    };
    let w = world(&[("p:1", true), ("p:2", true)]);
    let replace = |dom: &mut OmenDomain, inst: &str| {
        dom.submit_input(
            "cmd:replace",
            "core:replace_binding",
            None,
            Value::map([("instance_id", s(inst)), ("role_id", s("t:heir")), ("entity_id", s("p:2")), ("cause", s("abdication"))]),
        )
    };
    let p = pack(&graph(r#", "replacement_allowed": false"#)).unwrap();
    assert!(!p.graphs["t:g"].roles["t:heir"].replacement_allowed);
    let mut dom = domain(p, &w);
    let inst = start(&mut dom);
    dom.process_epoch(&w, 10).unwrap();
    let before = dom.state_hash();
    assert_eq!(replace(&mut dom, &inst).unwrap_err().code, ErrorCode::NotAuthorised);
    assert_eq!(dom.state_hash(), before, "a refused replacement changes nothing");
    assert_eq!(dom.instances[&inst].bindings["t:heir"].entities, vec!["p:1"]);

    let mut dom = domain(pack(&graph("")).unwrap(), &w);
    let inst = start(&mut dom);
    dom.process_epoch(&w, 10).unwrap();
    replace(&mut dom, &inst).unwrap();
    let b = &dom.instances[&inst].bindings["t:heir"];
    assert_eq!(b.entities, vec!["p:2"]);
    assert_eq!(b.replacement_history, vec![(vec!["p:1".to_string()], vec!["p:2".to_string()], "abdication".to_string(), 0)]);
    assert_eq!(pack(&graph(r#", "replacement_allowed": 0"#)).unwrap_err().code, ErrorCode::InvalidSchema);
}

/// SC-01.T3 (spec 11: "A role definition shall specify ... minimum and maximum cardinality"; 25.1 step 3: "Validate
/// ... role cardinality"): an inherited role takes every entity its source role bound, so a source that may bind more
/// entities than the inherited role allows, or fewer than it needs, is reported at the inherited role's definition
/// and the pack is refused, instead of passing validation and failing at run time on invariant 7.
#[test]
fn an_inherited_role_whose_source_may_bind_outside_its_cardinality_is_reported_at_validation() {
    let graph = |source: (i64, i64), inherited: (i64, i64)| {
        format!(
            r#"{{"roles": [
                {{"id": "t:crowd", "entity_type": "person", "mode": "collective", "min_cardinality": {}, "max_cardinality": {}}},
                {{"id": "t:speaker", "entity_type": "person", "mode": "inherited", "from_node": "t:gather", "from_role": "t:crowd",
                  "min_cardinality": {}, "max_cardinality": {}}}],
             "nodes": [{{"id": "t:gather", "roles": ["t:crowd"], "outcomes": [{{"id": "done", "when": {{"op": "lit", "value": "true"}}}}]}},
                       {{"id": "t:speak", "roles": ["t:speaker"], "outcomes": [{{"id": "done", "when": {{"op": "lit", "value": "true"}}}}]}}],
             "completion_condition": {{"op": "lit", "value": "false"}}}}"#,
            source.0, source.1, inherited.0, inherited.1
        )
    };
    let w = world(&[("p:1", true), ("p:2", true)]);
    // The source may bind two; the inherited role takes one: reported at the inherited role, and refused.
    for (source, inherited) in [((1, 2), (1, 1)), ((1, 1), (2, 2))] {
        let p = pack(&graph(source, inherited)).unwrap();
        let report = OmenDomain::validate_content(&p);
        let d = report.diagnostics.iter().find(|d| d.definition_id == "t:speaker").unwrap_or_else(|| panic!("{source:?} into {inherited:?}: no diagnostic at t:speaker: {:?}", report.diagnostics));
        assert_eq!((d.severity.as_str(), d.code.as_str()), ("error", "INVALID_SCHEMA"), "{d:?}");
        assert!(d.message.contains("t:crowd") && d.message.contains(&format!("{}..{}", source.0, source.1)), "{d:?}");
        assert!(!report.valid);
        let err = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), p, &w.capabilities()).err().expect("an invalid pack is refused");
        assert_eq!(err.code, ErrorCode::InvalidSchema);
    }
    // A source that always binds within the inherited role's cardinality is valid, and the inherited role takes
    // what it bound at run time.
    let p = pack(&graph((2, 2), (1, 2))).unwrap();
    assert!(OmenDomain::validate_content(&p).diagnostics.iter().all(|d| d.definition_id != "t:speaker"));
    let mut dom = domain(p, &w);
    let inst = start(&mut dom);
    dom.process_epoch(&w, 10).unwrap();
    dom.process_epoch(&w, 10).unwrap();
    assert_eq!(bound(&dom, &inst, "t:speak", "t:speaker"), Some(vec!["p:1".to_string(), "p:2".to_string()]));
}

/// GEN-06 and spec 7 ("A content manifest shall declare pack ID, version, schema version"): the content schema has a
/// version. Version 2 is version 1 (SPECIFICATION.md 1.0) with what `omen_addendum_01.md` adds to the graph document:
/// `activation_triggers`, and an obligation's `deadline_disposition` and `priority`. A pack that declares version 1
/// and uses them, or declares a version this loader does not know, is refused as INCOMPATIBLE_VERSION; a pack that
/// declares none is read as the current version.
#[test]
fn a_pack_declares_its_content_schema_version_and_a_version_that_lacks_what_it_uses_is_refused() {
    assert_eq!(load::CONTENT_SCHEMA_VERSION, 2);
    let pack_with = |version: &str, graph: &str| {
        let text = format!(r#"{{"pack_id": "t:pack"{version}, "graphs": {{"t:g": {graph}}}}}"#);
        load::content_pack(&json::parse(&text).unwrap())
    };
    let plain = r#"{"nodes": [{"id": "t:n"}], "obligations": [{"id": "t:o", "open_on": "t:n"}]}"#;
    let uses = [
        r#"{"nodes": [{"id": "t:n"}], "activation_triggers": [{"id": "t:on", "event_type": "t:e"}]}"#,
        r#"{"nodes": [{"id": "t:n"}], "obligations": [{"id": "t:o", "open_on": "t:n", "permitted_dispositions": ["x"], "deadline_disposition": {"disposition": "x", "status": "broken"}}]}"#,
        r#"{"nodes": [{"id": "t:n"}], "obligations": [{"id": "t:o", "open_on": "t:n", "priority": 3}]}"#,
    ];
    for version in ["", r#", "schema_version": 1"#, r#", "schema_version": 2"#] {
        assert!(pack_with(version, plain).is_ok(), "{version}");
    }
    for graph in uses {
        // Omitted schema_version defaults to version 1 (normative SPECIFICATION.md 1.0); version 2 is experimental
        // and must be declared explicitly (OM-R04.T1, OM-R04.T3).
        let omitted = pack_with("", graph).unwrap_err();
        assert_eq!(omitted.code, ErrorCode::IncompatibleVersion, "{graph}: {}", omitted.message);
        assert!(pack_with(r#", "schema_version": 2"#, graph).is_ok());
        let refused = pack_with(r#", "schema_version": 1"#, graph).unwrap_err();
        assert_eq!(refused.code, ErrorCode::IncompatibleVersion, "{graph}: {}", refused.message);
        assert!(refused.message.contains("schema version 2"), "{}", refused.message);
    }
    for bad in [r#", "schema_version": 3"#, r#", "schema_version": 0"#] {
        assert_eq!(pack_with(bad, plain).unwrap_err().code, ErrorCode::IncompatibleVersion, "{bad}");
    }
    assert_eq!(pack_with(r#", "schema_version": "2""#, plain).unwrap_err().code, ErrorCode::InvalidSchema);
}

#[test]
fn om_r01_t4_loaded_fixed_context_and_inherited_roles_enforce_required_fact_and_entity_type() {
    let pack_json = r#"{
        "pack_id": "t:invalid_cands",
        "graphs": {
            "t:g": {
                "roles": [
                    {"id": "t:fix", "entity_type": "person", "mode": "fixed", "entity": "p:1", "required_fact": "t:secret"},
                    {"id": "t:ctx", "entity_type": "person", "mode": "context", "context_key": "who", "required_fact": "t:secret"},
                    {"id": "t:src", "entity_type": "person", "mode": "fixed", "entity": "p:2"},
                    {"id": "t:inh_type", "entity_type": "officer", "mode": "inherited", "from_node": "t:seed", "from_role": "t:src"},
                    {"id": "t:inh_fact", "entity_type": "person", "mode": "inherited", "from_node": "t:seed", "from_role": "t:src", "required_fact": "t:secret"}
                ],
                "nodes": [
                    {"id": "t:seed", "roles": ["t:src"], "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:n_fix", "roles": ["t:fix"], "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:n_ctx", "roles": ["t:ctx"], "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:n_inh_type", "roles": ["t:inh_type"], "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]},
                    {"id": "t:n_inh_fact", "roles": ["t:inh_fact"], "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}
                ],
                "edges": [
                    {"id": "t:e1", "kind": "requires", "source": "t:seed", "target": "t:n_inh_type", "source_outcome": "ok"},
                    {"id": "t:e2", "kind": "requires", "source": "t:seed", "target": "t:n_inh_fact", "source_outcome": "ok"}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            }
        }
    }"#;
    let pack = load::content_pack(&json::parse(pack_json).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    w.add_entity("p:1", "person", true);
    w.add_entity("p:2", "person", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &w.capabilities()).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::from([("who".into(), "p:1".into())]), "cmd:1").unwrap();
    let r = dom.process_epoch(&w, 10).unwrap();
    // Only t:seed may select; all four invalid-candidate nodes must NOT be selected.
    let selected: Vec<&str> = dom.instances[&inst].occurrences.values().map(|o| o.node_id.as_str()).collect();
    assert_eq!(selected, vec!["t:seed"], "no invalid candidate may authorize a selection; deferred={:?}", r.deferred);
    let reason_of = |nid: &str| r.deferred.iter().find(|(_, n, _)| n == nid).map(|(_, _, why)| why.as_str()).unwrap_or("");
    assert!(reason_of("t:n_fix").contains("REQUIRED_FACT_NOT_KNOWN"), "fixed role reason: {}", reason_of("t:n_fix"));
    assert!(reason_of("t:n_ctx").contains("REQUIRED_FACT_NOT_KNOWN"), "context role reason: {}", reason_of("t:n_ctx"));
    assert!(reason_of("t:n_inh_type").contains("wrong entity type"), "inherited type reason: {}", reason_of("t:n_inh_type"));
    assert!(reason_of("t:n_inh_fact").contains("REQUIRED_FACT_NOT_KNOWN"), "inherited fact reason: {}", reason_of("t:n_inh_fact"));
}

#[test]
fn om_r02_t3_validate_content_diagnoses_invalid_references_across_all_definitions() {
    let pack_json = r#"{
        "pack_id": "t:bad_refs",
        "graphs": {
            "t:g": {
                "roles": [
                    {"id": "t:hero", "entity_type": "person", "mode": "dynamic"}
                ],
                "nodes": [
                    {
                        "id": "t:n1",
                        "roles": ["t:hero"],
                        "eligibility": {
                            "op": "all",
                            "args": [
                                {"op": "outcome_is", "node": "t:missing_node", "outcome": "ok"},
                                {"op": "outcome_is", "node": "t:n1", "outcome": "t:missing_outcome"},
                                {"op": "obligation_is", "obligation": "t:missing_ob", "status": "open"},
                                {"op": "latest_obligation_is", "obligation": "t:missing_ob2", "status": "fulfilled"},
                                {"op": "event_matched", "event_type": "t:ev", "scope": "role", "role": "t:missing_role_ev"},
                                {"op": "available", "role": "t:missing_role_avail"},
                                {"op": "attr_equals", "role": "t:missing_role_attr", "key": "k", "value": 1},
                                {"op": "knows", "observer": "t:missing_role_knows", "fact": "t:f"},
                                {"op": "relationship_at_least", "source": "t:missing_role_src", "target": "t:missing_role_dst", "dimension": "trust", "value": 5}
                            ]
                        },
                        "start_effects": [
                            {"type": "open_obligation", "obligation": "t:missing_open_ob"},
                            {"type": "dispose_obligation", "obligation": "t:real_ob", "disposition": "unpermitted_disp", "status": "fulfilled"},
                            {"type": "dispose_obligation", "obligation": "t:missing_disp_ob", "disposition": "done", "status": "fulfilled"},
                            {"type": "adjust_urgency", "node": "t:missing_urg_node", "delta": 5},
                            {"type": "request_world_action", "action": "t:act", "actor": "t:missing_actor_role"}
                        ],
                        "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"}}]
                    }
                ],
                "obligations": [
                    {
                        "id": "t:real_ob",
                        "open_on": "t:n1",
                        "permitted_dispositions": ["done"],
                        "deadline_ticks": 10,
                        "escalation": [{"id": "esc1", "after_ticks": 5, "urgency_delta": 5, "target_node": "t:missing_esc_target"}]
                    }
                ],
                "constraints": [
                    {
                        "id": "t:c1",
                        "target_node": "t:missing_constraint_target",
                        "condition": {"op": "obligation_is", "obligation": "t:missing_constraint_ob", "status": "open"},
                        "hard": true,
                        "reason_code": "C1"
                    }
                ],
                "outcome_groups": [
                    {
                        "id": "t:og1",
                        "min_count": 1,
                        "max_count": 1,
                        "members": [
                            {"node": "t:missing_og_node", "outcome": "done"},
                            {"node": "t:n1", "outcome": "t:missing_og_outcome"}
                        ]
                    }
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            }
        }
    }"#;
    let pack = load::content_pack(&json::parse(pack_json).unwrap()).unwrap();
    let report = OmenDomain::validate_content(&pack);
    assert!(!report.valid, "invalid references must fail validation");
    let has_ref_err = |needle: &str| {
        report
            .diagnostics
            .iter()
            .any(|d| d.severity == "error" && d.code == "UNKNOWN_REFERENCE" && d.message.contains(needle))
    };
    for expected in [
        "t:missing_node",
        "t:missing_outcome",
        "t:missing_ob",
        "t:missing_ob2",
        "t:missing_role_ev",
        "t:missing_role_avail",
        "t:missing_role_attr",
        "t:missing_role_knows",
        "t:missing_role_src",
        "t:missing_role_dst",
        "t:missing_open_ob",
        "unpermitted_disp",
        "t:missing_disp_ob",
        "t:missing_urg_node",
        "t:missing_actor_role",
        "t:missing_esc_target",
        "t:missing_constraint_target",
        "t:missing_constraint_ob",
        "t:missing_og_node",
        "t:missing_og_outcome",
    ] {
        assert!(has_ref_err(expected), "missing UNKNOWN_REFERENCE diagnostic for {expected:?}; got: {:?}", report.diagnostics);
    }
}

#[test]
fn om_r04_t1_schema_version_defaults_to_v1_and_v2_runs_as_experimental() {
    assert_eq!(load::DEFAULT_CONTENT_SCHEMA_VERSION, 1);
    assert_eq!(load::CONTENT_SCHEMA_VERSION, 2);

    let v1_plain = json::parse(r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n"}]}}}"#).unwrap();
    let p_omitted = load::content_pack(&v1_plain).unwrap();
    assert_eq!(p_omitted.schema_version, 1, "omitted schema_version must default to version 1");
    assert!(!p_omitted.is_experimental());

    // A pack that omits schema_version and uses v2-only fields (activation_triggers, deadline_disposition, obligation priority)
    // must be refused IncompatibleVersion (because omitted version = 1).
    let v2_untagged = json::parse(r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n"}], "activation_triggers": [{"id": "t:on", "event_type": "t:e"}]}}}"#).unwrap();
    assert_eq!(load::content_pack(&v2_untagged).unwrap_err().code, ErrorCode::IncompatibleVersion);

    // Declaring schema_version: 2 runs explicitly as experimental.
    let v2_tagged = json::parse(r#"{"pack_id": "t:p", "schema_version": 2, "graphs": {"t:g": {"nodes": [{"id": "t:n"}], "activation_triggers": [{"id": "t:on", "event_type": "t:e"}]}}}"#).unwrap();
    let p_v2 = load::content_pack(&v2_tagged).unwrap();
    assert_eq!(p_v2.schema_version, 2);
    assert!(p_v2.is_experimental());

    // Addendum 01 documents all four concrete JSON extensions (cond ops, gates, RoleHold, RepeatScope::Binding).
    let addendum = include_str!("../omen_addendum_01.md");
    for needle in ["event_within", "latest_obligation_is", "gate_active", "has_assertion", "set_gate", "clear_gate", "RoleHold", "key_roles", "experimental"] {
        assert!(addendum.contains(needle), "omen_addendum_01.md must document {needle:?}");
    }
}

#[test]
fn om_r04_t2_and_t3_strict_loader_and_validator_reject_unknown_keys_coercions_and_policy_violations() {
    // 1. Graph default_policy is parsed and inherited by nodes omitting policy; unknown default_policy/node.policy fails InvalidSchema (never coerced!).
    let obs_graph = json::parse(r#"{"pack_id": "t:p", "graphs": {"t:g": {
        "default_policy": "observational",
        "nodes": [{"id": "t:n", "kind": "world_action",
                   "outcomes": [{"id": "done", "when": {"op": "lit", "value": "true"},
                                 "effects": [{"type": "request_world_action", "action": "t:do"}]}]}]
    }}}"#).unwrap();
    let pack = load::content_pack(&obs_graph).unwrap();
    assert_eq!(pack.graphs["t:g"].default_policy, omen::ControlPolicy::Observational);
    assert_eq!(pack.graphs["t:g"].nodes["t:n"].policy, omen::ControlPolicy::Observational);
    let rep = OmenDomain::validate_content(&pack);
    assert!(!rep.valid && rep.diagnostics.iter().any(|d| d.code == "POLICY_VIOLATION"), "observational outcome world request must fail validation: {:?}", rep.diagnostics);

    // 2. NodeKind::Narrative and NodeKind::Observe external request violations are caught.
    let bad_kinds = json::parse(r#"{"pack_id": "t:p", "graphs": {"t:g": {
        "arcs": ["a1"],
        "nodes": [
            {"id": "t:narr", "arc_id": "a1", "kind": "narrative",
             "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"},
                           "effects": [{"type": "request_host_task", "task": "t:h"}]}]},
            {"id": "t:obs", "arc_id": "a1", "kind": "observe",
             "start_effects": [{"type": "request_world_action", "action": "t:w"}]},
            {"id": "t:bad_arc", "arc_id": "a_missing", "kind": "narrative"}
        ]
    }}}"#).unwrap();
    let rep = OmenDomain::validate_content(&load::content_pack(&bad_kinds).unwrap());
    assert!(rep.diagnostics.iter().any(|d| d.definition_id == "t:narr" && d.code == "POLICY_VIOLATION"), "{:?}", rep.diagnostics);
    assert!(rep.diagnostics.iter().any(|d| d.definition_id == "t:obs" && d.code == "POLICY_VIOLATION"), "{:?}", rep.diagnostics);
    assert!(rep.diagnostics.iter().any(|d| d.definition_id == "t:bad_arc" && d.code == "UNKNOWN_REFERENCE"), "{:?}", rep.diagnostics);

    // 3. Directed policy stays UNSUPPORTED (specified in 13, not built); Scripted requires an alternate_disposition (spec 13).
    let j_dir = json::parse(r#"{"pack_id": "t:p", "graphs": {"t:g": {"default_policy": "directed", "nodes": [{"id": "t:n"}]}}}"#).unwrap();
    let rep_dir = OmenDomain::validate_content(&load::content_pack(&j_dir).unwrap());
    assert!(!rep_dir.valid && rep_dir.diagnostics.iter().any(|d| d.code == "UNSUPPORTED"), "directed must be diagnosed UNSUPPORTED: {:?}", rep_dir.diagnostics);
    let j_scr_no_alt = json::parse(r#"{"pack_id": "t:p", "graphs": {"t:g": {"default_policy": "scripted", "nodes": [{"id": "t:n"}]}}}"#).unwrap();
    let rep_scr = OmenDomain::validate_content(&load::content_pack(&j_scr_no_alt).unwrap());
    assert!(!rep_scr.valid && rep_scr.diagnostics.iter().any(|d| d.code == "INVALID_SCHEMA"), "scripted without alternate_disposition must fail validation: {:?}", rep_scr.diagnostics);

    // 4. Silent coercions are now refused with InvalidSchema.
    let bad_coercions = [
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"default_policy": "wild"}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n", "policy": "wild"}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n", "repeat": {"max_count": 0}}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n", "repeat": {"max_count": -2}}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n", "start_effects": [{"type": "dispose_obligation", "obligation": "t:o", "disposition": "x", "status": "bogus"}]}]}}}"#,
        r#"{"pack_id": "t:p", "schema_version": 2, "graphs": {"t:g": {"activation_triggers": [{"id": "t:tr", "event_type": "t:e", "max_instances": -1}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n", "roles": [123]}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"outcome_groups": [{"id": "t:og", "members": [{"node": "t:n"}]}]}}}"#,
    ];
    for text in bad_coercions {
        let err = load::content_pack(&json::parse(text).unwrap()).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidSchema, "coercion case must fail InvalidSchema: {text} -> {err:?}");
    }

    // 5. Unknown keys -> InvalidSchema; explicitly unsupported spec fields -> Unsupported.
    let unknown_cases = [
        r#"{"pack_id": "t:p", "bogus_top": 1, "graphs": {}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"bogus_graph_key": true}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"roles": [{"id": "t:r", "bogus_role": 1}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n", "bogus_node": 1}]}}}"#,
    ];
    for text in unknown_cases {
        let err = load::content_pack(&json::parse(text).unwrap()).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidSchema, "unknown key must fail InvalidSchema: {text} -> {err:?}");
    }
    let unsupported_cases = [
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"roles": [{"id": "t:r", "ranking_expression": "x + 1"}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"roles": [{"id": "t:r", "selection_predicate": {"op": "lit", "value": "true"}}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:n", "triggers": []}]}}}"#,
    ];
    for text in unsupported_cases {
        let err = load::content_pack(&json::parse(text).unwrap()).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported, "unsupported spec key must fail Unsupported: {text} -> {err:?}");
    }
}

#[test]
fn an_observe_node_that_asks_the_world_or_the_host_is_refused() {
    // Spec 8.1 (tw 539): Observe nodes recognize committed occurrences and must not issue external requests in
    // start_effects, outcomes, or late_result_policy.
    for case in [
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:obs", "kind": "observe", "start_effects": [{"type": "request_world_action", "action": "t:act"}]}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:obs", "kind": "observe", "start_effects": [{"type": "request_host_task", "task": "t:ask"}]}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:obs", "kind": "observe", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "request_world_action", "action": "t:act"}]}]}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:obs", "kind": "observe", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "request_host_task", "task": "t:ask"}]}]}]}}}"#,
    ] {
        let pack = load::content_pack(&json::parse(case).unwrap()).unwrap();
        let rep = OmenDomain::validate_content(&pack);
        assert!(!rep.valid && rep.diagnostics.iter().any(|d| d.definition_id == "t:obs" && d.code == "POLICY_VIOLATION"), "case must fail POLICY_VIOLATION: {case} -> {:?}", rep.diagnostics);
    }
}

#[test]
fn the_outcome_of_a_node_that_asks_for_something_may_ask_for_what_follows() {
    // Spec 8.1 and 16: the kind says what the node asks for when it starts; "creating an external request" is an effect,
    // and an outcome commits its effects, so once the answer is in, the outcome may ask for something of another kind.
    for kind in ["world_action", "host_task", "disclose"] {
        for effect in [r#"{"type": "request_world_action", "action": "t:act"}"#, r#"{"type": "request_host_task", "task": "t:ask"}"#, r#"{"type": "request_disclosure", "audience": "a:1", "content": "t:c"}"#] {
            let case = format!(r#"{{"pack_id": "t:p", "graphs": {{"t:g": {{"nodes": [{{"id": "t:n", "kind": "{kind}", "outcomes": [{{"id": "ok", "when": {{"op": "lit", "value": "true"}}, "effects": [{effect}]}}]}}]}}}}}}"#);
            let rep = OmenDomain::validate_content(&load::content_pack(&json::parse(&case).unwrap()).unwrap());
            assert!(!rep.diagnostics.iter().any(|d| d.code == "POLICY_VIOLATION"), "{case} -> {:?}", rep.diagnostics);
        }
    }
}

#[test]
fn a_narrative_node_that_changes_more_than_narrative_state_is_refused() {
    // Spec 8.1 (tw 539): Narrative nodes change only narrative state; Disclose/HostTask/WorldAction match their effect kinds.
    for case in [
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:nar", "kind": "narrative", "start_effects": [{"type": "request_world_action", "action": "t:act"}]}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:nar", "kind": "narrative", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}, "effects": [{"type": "request_disclosure", "audience": "a:1", "content": "c:1"}]}]}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:nar", "kind": "narrative", "late_result_policy": {"kind": "compensate", "target_adapter": "world", "action": "t:undo"}}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:disc", "kind": "disclose", "start_effects": [{"type": "request_world_action", "action": "t:act"}]}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:ht", "kind": "host_task", "start_effects": [{"type": "request_world_action", "action": "t:act"}]}]}}}"#,
        r#"{"pack_id": "t:p", "graphs": {"t:g": {"nodes": [{"id": "t:wa", "kind": "world_action", "start_effects": [{"type": "request_host_task", "task": "t:ask"}]}]}}}"#,
    ] {
        let pack = load::content_pack(&json::parse(case).unwrap()).unwrap();
        let rep = OmenDomain::validate_content(&pack);
        assert!(!rep.valid && rep.diagnostics.iter().any(|d| d.code == "POLICY_VIOLATION"), "kind mismatch must fail POLICY_VIOLATION: {case} -> {:?}", rep.diagnostics);
    }
}

#[test]
fn tw502_and_tw544_dispose_obligation_effect_and_resolution_conditions_are_loaded_and_validated() {
    // tw 502: validate_content reports a dispose_obligation effect with an unpermitted disposition or mismatched disposition_states.
    let bad_eff = json::parse(r#"{
        "pack_id": "t:obv",
        "graphs": {"t:g": {
            "nodes": [{"id": "t:n", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"},
                "effects": [{"type": "dispose_obligation", "obligation": "t:duty", "disposition": "unpermitted", "status": "fulfilled"}]}]}],
            "obligations": [{"id": "t:duty", "open_on": "t:n", "permitted_dispositions": ["repaid", "lapsed"], "deadline_ticks": 5}]
        }}
    }"#).unwrap();
    let rep = OmenDomain::validate_content(&load::content_pack(&bad_eff).unwrap());
    assert!(!rep.valid && rep.diagnostics.iter().any(|d| d.definition_id == "t:n" && d.code == "UNKNOWN_REFERENCE"), "{:?}", rep.diagnostics);

    // Mismatched disposition_states mapping is refused at validation.
    let bad_map = json::parse(r#"{
        "pack_id": "t:obv2",
        "graphs": {"t:g": {
            "nodes": [{"id": "t:n", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"},
                "effects": [{"type": "dispose_obligation", "obligation": "t:duty", "disposition": "lapsed", "status": "fulfilled"}]}]}],
            "obligations": [{"id": "t:duty", "open_on": "t:n", "permitted_dispositions": ["repaid", "lapsed"],
                "disposition_states": {"repaid": "fulfilled", "lapsed": "broken"}, "deadline_ticks": 5}]
        }}
    }"#).unwrap();
    let rep = OmenDomain::validate_content(&load::content_pack(&bad_map).unwrap());
    assert!(!rep.valid && rep.diagnostics.iter().any(|d| d.code == "INVALID_SCHEMA"), "{:?}", rep.diagnostics);

    // tw 544: resolution_conditions load cleanly and validate disposition, terminal status, and condition refs.
    let good_rc = json::parse(r#"{
        "pack_id": "t:rc",
        "graphs": {"t:g": {
            "nodes": [{"id": "t:open", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}],
            "obligations": [{"id": "t:duty", "open_on": "t:open", "permitted_dispositions": ["repaid", "forgiven"],
                "deadline_ticks": 10,
                "resolution_conditions": [
                    {"disposition": "repaid", "status": "fulfilled", "when": {"op": "fact_equals", "key": "t:paid", "value": true}}
                ]}]
        }}
    }"#).unwrap();
    let pack = load::content_pack(&good_rc).unwrap();
    assert_eq!(pack.graphs["t:g"].obligation_resolution_conditions["t:duty"].len(), 1);
    assert!(OmenDomain::validate_content(&pack).valid);

    let bad_rc = json::parse(r#"{
        "pack_id": "t:rc_bad",
        "graphs": {"t:g": {
            "nodes": [{"id": "t:open", "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}],
            "obligations": [{"id": "t:duty", "open_on": "t:open", "permitted_dispositions": ["repaid"],
                "deadline_ticks": 10,
                "resolution_conditions": [
                    {"disposition": "bogus", "status": "fulfilled", "when": {"op": "lit", "value": "true"}}
                ]}]
        }}
    }"#).unwrap();
    let rep = OmenDomain::validate_content(&load::content_pack(&bad_rc).unwrap());
    assert!(!rep.valid && rep.diagnostics.iter().any(|d| d.definition_id == "t:duty" && d.code == "UNKNOWN_REFERENCE"), "{:?}", rep.diagnostics);
}
