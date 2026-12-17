//! OMEN and the shared vocabulary (NEXUS specification 15; authoring guidance section 6, AA-020 to AA-028).
//!
//! OMEN publishes the names it defines itself as a `nexus::Vocabulary`, lists every shared name a content pack
//! uses, and can refuse a pack that uses a name the vocabulary does not define. It reads no other part's records
//! to do so, and it still loads and runs a pack with no vocabulary at all.
//!
//! The content here is neutral: the engine's own `example:inquiry` reference scenario, and an audit that uses
//! every place the pack format can name a shared symbol.

use nexus::{json, ErrorCode, Reference, Symbol, SymbolKind, Value, Vocabulary};
use omen::logic::CondExpr;
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::vocabulary::{InputType, JournalEventType, OWNER, VERSION};
use omen::{scenario, ContentPack, DomainConfig, OmenDomain};
use std::collections::{BTreeMap, BTreeSet};

type Use = (&'static str, &'static str, &'static str);

fn listed(refs: &[Reference]) -> Vec<(&str, &str, &str)> {
    refs.iter().map(|r| (r.kind.as_str(), r.id.as_str(), r.at.as_str())).collect()
}

fn kind(name: &str) -> SymbolKind {
    SymbolKind::parse(name).unwrap()
}

/// A declaration as the owner of the world's names would write it. OMEN does not read the definition.
fn declared(kind: SymbolKind, id: &str) -> Symbol {
    let definition = match kind {
        SymbolKind::Attribute => Value::map([("of", "individual".into())]),
        _ => Value::Map(BTreeMap::new().into()),
    };
    Symbol::new(kind, id, "example:world", "1", definition).unwrap()
}

/// OMEN's built-in names plus the given declarations, with one name of the whole set left out.
fn vocabulary_without(own: &[(&str, &str)], missing: Option<(&str, &str)>) -> Vocabulary {
    let mut v = Vocabulary::new();
    for s in nexus::builtin_vocabulary().symbols().chain(omen::builtin_vocabulary().symbols()) {
        if missing != Some((s.kind.as_str(), s.id.as_str())) {
            v.define(s.clone()).unwrap();
        }
    }
    for (k, id) in own {
        if missing != Some((*k, *id)) {
            v.define(declared(kind(k), id)).unwrap();
        }
    }
    v
}

fn as_details(uses: &[Use]) -> Value {
    Value::List(uses.iter().map(|(k, id, at)| Reference::new(kind(k), id, at).to_value()).collect())
}

/// Every distinct name in `uses`, in first-use order.
fn names(uses: &[Use]) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    for (k, id, _) in uses {
        if !out.contains(&(*k, *id)) {
            out.push((*k, *id));
        }
    }
    out
}

/// Takes each name away in turn and requires exactly its uses to be reported, by `Vocabulary::check` and by the
/// pack's own check, in the pack's order.
fn each_missing_name_is_reported_where_it_is_used(pack: &ContentPack, own: &[(&str, &str)], uses: &[Use]) {
    assert_eq!(listed(&pack.references()), uses);
    let whole = vocabulary_without(own, None);
    assert_eq!(whole.check(&pack.references()), vec![]);
    pack.check_vocabulary(&whole).unwrap();
    for (k, id) in names(uses) {
        let expected: Vec<Use> = uses.iter().copied().filter(|u| (u.0, u.1) == (k, id)).collect();
        assert!(!expected.is_empty());
        let v = vocabulary_without(own, Some((k, id)));
        assert_eq!(listed(&v.check(&pack.references())), expected, "without {k} {id}");
        let e = pack.check_vocabulary(&v).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnknownReference, "without {k} {id}");
        assert_eq!(e.details.get("unresolved"), Some(&as_details(&expected)), "without {k} {id}");
        assert_eq!(e.details.get("pack_id").and_then(Value::as_str), Some(pack.pack_id.as_str()));
        assert!(e.message.contains(id) && e.message.contains(expected[0].2), "{}", e.message);
    }
}

// ---------------------------------------------------------------- the names OMEN defines

#[test]
fn the_built_in_names_are_a_vocabulary_owned_by_omen_core() {
    let v = omen::builtin_vocabulary();
    assert_eq!((OWNER, VERSION), ("omen:core", env!("CARGO_PKG_VERSION")));
    for s in v.symbols() {
        assert_eq!((s.owner.as_str(), s.version.as_str()), (OWNER, VERSION), "{} {}", s.kind.as_str(), s.id);
    }
    assert_eq!(v.local(OWNER).count(), v.len());
    assert!(v.unresolved_in_definitions().is_empty(), "{:?}", v.unresolved_in_definitions());

    let of = |k: SymbolKind| -> Vec<&str> { v.of_kind(k).map(|s| s.id.as_str()).collect() };
    // The inputs the domain accepts, and the one request it makes under a name of its own.
    assert_eq!(
        of(SymbolKind::Action),
        [
            "core:acknowledge_disclosure",
            "core:cancel_instance",
            "core:cancel_occurrence",
            "core:disclose",
            "core:dispose_obligation",
            "core:ingest_external_event",
            "core:instantiate_graph",
            "core:record_request_ack",
            "core:record_request_dispatched",
            "core:record_task_result",
            "core:replace_binding",
            "core:resume_instance",
            "core:resume_obligation",
            "core:suspend_instance",
            "core:suspend_obligation",
        ]
    );
    // The types of event in the narrative journal.
    assert_eq!(
        of(SymbolKind::Event),
        [
            "assertion.established",
            "assertion.reinterpreted",
            "binding.replaced",
            "constraint.conflict",
            "constraint.diagnostic",
            "diagnostic.cycle_detected",
            "diagnostic.journal_compacted",
            "diagnostic.limit_reached",
            "disclosure.acknowledged",
            "edge.processed",
            "epoch.merged",
            "epoch.restarted",
            "epoch.resumed",
            "graph.cancelled",
            "graph.failed",
            "graph.instantiated",
            "graph.milestone_blocked",
            "graph.resolved",
            "graph.resumed",
            "graph.suspended",
            "hold.result",
            "node.cancelled",
            "node.expired",
            "node.failed",
            "node.invalidated",
            "node.resolved",
            "node.resumed",
            "node.selected",
            "node.suspended",
            "obligation.deadline_expired",
            "obligation.disposed",
            "obligation.escalated",
            "obligation.opened",
            "obligation.resumed",
            "obligation.suspended",
            "outcome.ambiguous",
            "policy.blocked",
            "request.late_result",
            "request.retried",
            "role.hold_released",
            "role.hold_requested",
            "scripted.alternate",
        ]
    );
    // `public` is owned by NEXUS, so OMEN declares no observer policies of its own.
    assert!(of(SymbolKind::ObserverPolicy).is_empty());
    // OMEN defines no entity type, fact, relationship or resource: those belong to whoever fills the world slot.
    assert_eq!(v.len(), 15 + 42);

    // An action says what it takes; an event says what it carries.
    let field_names = |k: SymbolKind, id: &str, list: &str| -> Vec<String> {
        let s = v.get(k, id).unwrap_or_else(|| panic!("{id}"));
        s.definition.get(list).and_then(Value::as_list).unwrap().iter().map(|f| f.get("name").and_then(Value::as_str).unwrap().to_string()).collect()
    };
    assert_eq!(field_names(SymbolKind::Action, "core:record_task_result", "parameters"), ["request_id", "status", "result"]);
    assert_eq!(field_names(SymbolKind::Action, "core:replace_binding", "parameters"), ["instance_id", "role_id", "entity_id", "cause"]);
    assert_eq!(field_names(SymbolKind::Action, "core:instantiate_graph", "parameters"), ["graph_id", "context"]);
    assert_eq!(field_names(SymbolKind::Action, "core:disclose", "parameters"), ["audience_id", "content_ref", "data", "permitted_facts", "perspective", "ack_schema"]);
    assert_eq!(field_names(SymbolKind::Action, "core:acknowledge_disclosure", "parameters"), ["request_id", "acknowledgment"]);
    assert_eq!(field_names(SymbolKind::Action, "core:suspend_obligation", "parameters"), ["instance_id", "obligation_def_id"]);
    assert_eq!(field_names(SymbolKind::Action, "core:resume_obligation", "parameters"), ["instance_id", "obligation_def_id"]);
    assert_eq!(field_names(SymbolKind::Event, "graph.milestone_blocked", "fields"), ["group_id", "code", "count", "min_count", "max_count", "arc_id", "fallback"]);
    assert_eq!(field_names(SymbolKind::Event, "graph.failed", "fields"), ["graph_id", "reason"]);
    assert_eq!(field_names(SymbolKind::Event, "obligation.suspended", "fields"), ["obligation_id"]);
    assert_eq!(field_names(SymbolKind::Event, "role.hold_requested", "fields"), ["role", "entity", "hold"]);
    assert_eq!(field_names(SymbolKind::Event, "node.selected", "fields"), ["score"]);
    assert_eq!(field_names(SymbolKind::Event, "epoch.resumed", "fields"), ["token"]);
    assert_eq!(field_names(SymbolKind::Event, "epoch.restarted", "fields"), ["token", "from_tick", "from_revision", "from_cursor", "to_tick", "to_revision", "to_cursor", "reason"]);
}

#[test]
fn the_built_in_vocabulary_round_trips_as_a_symbol_file() {
    let v = omen::builtin_vocabulary();
    let file = v.to_file(OWNER, VERSION);
    let text = json::encode(&file);
    let mut again = Vocabulary::new();
    again.add_file(&json::parse(&text).unwrap()).unwrap();
    assert_eq!(again.hash(), v.hash());
    assert_eq!(again.len(), v.len());
    assert_eq!(json::encode(&again.to_file(OWNER, VERSION)), text);
    assert_eq!(again.imported(OWNER).count(), 0, "every built-in name is OMEN's own");
    // Built twice, it is the same file: nothing in it depends on when or where it was built.
    assert_eq!(json::encode(&omen::builtin_vocabulary().to_file(OWNER, VERSION)), text);
    // A plain JSON reader finds the names with no engine: this is all a script in a host needs to do.
    let entries = file.get("symbols").and_then(Value::as_list).unwrap();
    let has = |k: &str, id: &str| entries.iter().any(|s| s.get("kind").and_then(Value::as_str) == Some(k) && s.get("id").and_then(Value::as_str) == Some(id));
    assert!(has("action", "core:record_task_result") && has("event", "graph.resolved") && !has("observer_policy", "public"));
}

#[test]
fn the_built_in_actions_are_the_inputs_the_domain_accepts() {
    let v = omen::builtin_vocabulary();
    let inputs: Vec<&str> = v.of_kind(SymbolKind::Action).filter(|s| s.definition.get("role").and_then(Value::as_str) == Some("input")).map(|s| s.id.as_str()).collect();
    let mut catalog: Vec<&str> = InputType::ALL.iter().map(|t| t.as_str()).collect();
    catalog.sort();
    assert_eq!(inputs, catalog);
    assert_eq!(inputs.len(), 14);

    let world = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), ContentPack::new("example:empty", "1"), &world.capabilities()).unwrap();
    // The domain knows every one of them: whatever it says about an empty payload, it is not "unknown input type".
    for (n, name) in inputs.iter().enumerate() {
        if let Err(e) = dom.submit_input(&format!("c:{n}"), name, None, Value::map([])) {
            assert!(!e.message.contains("unknown input type"), "{name}: {}", e.message);
        }
    }
    // And it knows no other.
    for other in ["core:disclose", "core:not_an_input", "record_task_result", "core:start_graph"] {
        let e = dom.submit_input(&format!("x:{other}"), other, None, Value::map([])).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidSchema);
        assert!(e.message.contains("unknown input type"), "{}", e.message);
    }
    assert_eq!(InputType::parse("core:record_task_result"), Some(InputType::RecordTaskResult));
    assert_eq!(InputType::parse("core:instantiate_graph"), Some(InputType::InstantiateGraph));
    assert_eq!(InputType::parse("core:disclose"), None);
}

fn inquiry_world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("inquiry_world");
    for id in ["person:reviewer", "person:w1", "person:w2", "person:w3"] {
        w.add_entity(id, "individual", true);
    }
    for witness in ["person:w1", "person:w2", "person:w3"] {
        w.set_belief(witness, "example:report_location", true);
        w.set_relationship(witness, "person:reviewer", "example:trust", 80);
    }
    w.emit_event("example:review_requested", Value::map([]));
    w
}

fn done(d: &mut OmenDomain, input: &str, request: &str) {
    d.submit_input(&format!("{input}:{request}"), input, None, Value::map([("request_id", request.into()), ("status", "completed".into())])).unwrap();
}

/// Runs the reference scenario two ways and a graph with a held role, and returns the domains as they ended.
fn domains_after_running() -> Vec<(ContentPack, OmenDomain)> {
    let mut out = Vec::new();
    let reviewer = || BTreeMap::from([("reviewer_id".into(), Value::from("person:reviewer"))]);

    // Cooperation succeeds.
    let world = inquiry_world();
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:1", "inquiry_world", 1), scenario::inquiry_pack(), &world.capabilities()).unwrap();
    dom.instantiate_graph("example:inquiry", reviewer(), "cmd:inst").unwrap();
    dom.process_epoch(&world, 10).unwrap();
    let request = dom.read_pending_requests(Some("world"))[0].request_id.clone();
    done(&mut dom, "core:record_task_result", &request);
    dom.process_epoch(&world, 10).unwrap();
    let request = dom.read_pending_requests(Some("disclosure"))[0].request_id.clone();
    done(&mut dom, "core:acknowledge_disclosure", &request);
    // A second answer to a request that has ended is recorded and changes nothing.
    done(&mut dom, "core:record_task_result", &request);
    dom.process_epoch(&world, 10).unwrap();
    assert_eq!(dom.instances.values().next().unwrap().terminal_outcome.as_deref(), Some("explained"));
    out.push((scenario::inquiry_pack(), dom));

    // No witness: the deadline resolves it.
    let mut world = inquiry_world();
    for w in ["person:w1", "person:w2", "person:w3"] {
        world.set_available(w, false);
    }
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:3", "inquiry_world", 1), scenario::inquiry_pack(), &world.capabilities()).unwrap();
    dom.instantiate_graph("example:inquiry", reviewer(), "cmd:inst").unwrap();
    dom.process_epoch(&world, 10).unwrap();
    world.advance_tick(20);
    dom.process_epoch(&world, 10).unwrap();
    assert_eq!(dom.instances.values().next().unwrap().terminal_outcome.as_deref(), Some("impossible"));
    out.push((scenario::inquiry_pack(), dom));

    // A role that holds whoever fills it, and an obligation an administrator disposes of.
    let pack = omen::load::content_pack(&json::parse(HEARING).unwrap()).unwrap();
    let mut world = ReferenceNarrativeWorld::new("w");
    world.add_entity("person:a", "individual", true);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 3), pack.clone(), &world.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:trial", BTreeMap::new(), "i1").unwrap();
    dom.process_epoch(&world, 100).unwrap();
    for adapter in ["world", "host"] {
        let request = dom.read_pending_requests(Some(adapter))[0].request_id.clone();
        done(&mut dom, "core:record_task_result", &request);
    }
    dom.submit_input(
        "waive",
        "core:dispose_obligation",
        None,
        Value::map([("instance_id", inst.as_str().into()), ("obligation_def_id", "example:hear_the_witness".into()), ("disposition", "heard".into()), ("status", "fulfilled".into())]),
    )
    .unwrap();
    dom.process_epoch(&world, 100).unwrap();
    assert_eq!(dom.instances[&inst].status, omen::InstanceStatus::Resolved);
    out.push((pack, dom));
    out
}

const HEARING: &str = r#"{
  "pack_id": "example:trial_pack",
  "graphs": {"example:trial": {
    "version": 1,
    "completion_condition": {"op": "outcome_is", "node": "example:hearing", "outcome": "heard"},
    "roles": [{"id": "example:witness", "hold": {"refuses": ["*"], "reason": "must testify"}}],
    "nodes": [{"id": "example:hearing", "kind": "host_task", "roles": ["example:witness"],
               "start_effects": [{"type": "request_host_task", "task": "example:hold_hearing"}],
               "outcomes": [{"id": "heard", "order": 1, "when": {"op": "request_result_is", "value": "completed"}}]}],
    "obligations": [{"id": "example:hear_the_witness", "open_on": "example:hearing", "permitted_dispositions": ["heard"]}]
  }}
}"#;

#[test]
fn every_event_the_domain_records_is_a_built_in_event_with_the_fields_it_declares() {
    let v = omen::builtin_vocabulary();
    let mut seen = BTreeSet::new();
    for (_, dom) in domains_after_running() {
        for e in &dom.journal {
            let symbol = v.get(SymbolKind::Event, &e.event_type).unwrap_or_else(|| panic!("{} is not a built-in event", e.event_type));
            let declared: BTreeSet<&str> = symbol.definition.get("fields").and_then(Value::as_list).unwrap().iter().map(|f| f.get("name").and_then(Value::as_str).unwrap()).collect();
            let carried: BTreeSet<&str> = e.payload.as_map().unwrap().keys().map(|k| k.as_str()).collect();
            assert_eq!(carried, declared, "{}", e.event_type);
            seen.insert(e.event_type.clone());
        }
    }
    let seen: Vec<&str> = seen.iter().map(String::as_str).collect();
    assert_eq!(
        seen,
        [
            "assertion.established",
            "assertion.reinterpreted",
            "disclosure.acknowledged",
            "graph.instantiated",
            "graph.resolved",
            "hold.result",
            "node.resolved",
            "node.selected",
            "obligation.deadline_expired",
            "obligation.disposed",
            "obligation.escalated",
            "obligation.opened",
            "request.late_result",
            "role.hold_released",
            "role.hold_requested",
        ],
        "the runs above reach these; the rest of the catalog is the same enumeration"
    );
    let mut catalog: Vec<&str> = JournalEventType::ALL.iter().map(|t| t.as_str()).collect();
    catalog.sort();
    assert_eq!(catalog, v.of_kind(SymbolKind::Event).map(|s| s.id.as_str()).collect::<Vec<_>>());
}

#[test]
fn every_action_the_domain_asks_for_is_one_the_pack_is_said_to_use() {
    let mut asked = BTreeSet::new();
    for (pack, dom) in domains_after_running() {
        let uses = pack.references();
        for r in dom.outbox.values() {
            assert!(
                uses.iter().any(|u| u.kind == SymbolKind::Action && u.id == r.action_type),
                "{} is asked of the {} adapter and is not among the pack's references",
                r.action_type,
                r.target_adapter
            );
            asked.insert((r.target_adapter.clone(), r.action_type.clone()));
        }
    }
    let asked: Vec<(&str, &str)> = asked.iter().map(|(a, t)| (a.as_str(), t.as_str())).collect();
    assert_eq!(
        asked,
        [("disclosure", "core:disclose"), ("host", "example:hold_hearing"), ("world", "core:place_hold"), ("world", "core:release_hold"), ("world", "example:share_report")]
    );
}

// ---------------------------------------------------------------- the shared names a pack uses

/// The names the reference scenario takes from whoever fills the world slot.
const INQUIRY_NAMES: &[(&str, &str)] = &[
    ("entity_type", "individual"),
    ("predicate", "example:report_location"),
    ("relationship", "example:trust"),
    ("event", "example:review_requested"),
    ("action", "example:share_report"),
];

const INQUIRY_USES: &[Use] = &[
    ("entity_type", "individual", "graphs/example:inquiry/roles/example:reviewer"),
    ("entity_type", "individual", "graphs/example:inquiry/roles/example:witness"),
    ("predicate", "example:report_location", "graphs/example:inquiry/roles/example:witness"),
    ("observer_policy", "public", "graphs/example:inquiry/nodes/example:close_inquiry"),
    ("observer_policy", "public", "graphs/example:inquiry/nodes/example:identify_witness"),
    ("event", "example:review_requested", "graphs/example:inquiry/nodes/example:open_inquiry"),
    ("observer_policy", "public", "graphs/example:inquiry/nodes/example:open_inquiry"),
    ("action", "core:disclose", "graphs/example:inquiry/nodes/example:publish_findings"),
    ("observer_policy", "public", "graphs/example:inquiry/nodes/example:publish_findings"),
    ("predicate", "example:report_location", "graphs/example:inquiry/nodes/example:reveal_report"),
    ("relationship", "example:trust", "graphs/example:inquiry/nodes/example:reveal_report"),
    ("action", "example:share_report", "graphs/example:inquiry/nodes/example:reveal_report"),
    ("observer_policy", "public", "graphs/example:inquiry/nodes/example:reveal_report"),
    ("observer_policy", "public", "graphs/example:inquiry/nodes/example:review_deadline"),
];

#[test]
fn the_reference_scenario_resolves_against_the_built_ins_and_its_own_declarations() {
    each_missing_name_is_reported_where_it_is_used(&scenario::inquiry_pack(), INQUIRY_NAMES, INQUIRY_USES);
    // The built-ins alone do not hold the world's names, and the world's names alone do not hold OMEN's.
    let pack = scenario::inquiry_pack();
    let mut builtins = nexus::builtin_vocabulary();
    for s in omen::builtin_vocabulary().symbols() {
        builtins.define(s.clone()).unwrap();
    }
    let alone = builtins.check(&pack.references());
    assert_eq!(alone.len(), 7, "{alone:?}");
    assert!(alone.iter().all(|r| INQUIRY_NAMES.contains(&(r.kind.as_str(), r.id.as_str()))));
    let mut world_only = Vocabulary::new();
    for (k, id) in INQUIRY_NAMES {
        world_only.define(declared(kind(k), id)).unwrap();
    }
    let missing: BTreeSet<(&str, String)> = world_only.check(&pack.references()).into_iter().map(|r| (r.kind.as_str(), r.id)).collect();
    assert_eq!(missing, BTreeSet::from([("action", "core:disclose".to_string()), ("observer_policy", "public".to_string())]));
}

/// An audit, written as the data an authoring tool exports. It uses every place the pack format can name a
/// shared symbol, and every place that names only the narrative's own things.
const AUDIT: &str = r#"{
  "pack_id": "example:audit_pack",
  "version": "2",
  "required_capabilities": ["state.query", "history.read"],
  "graphs": {"example:audit": {
    "version": 1,
    "arcs": ["example:books"],
    "completion_condition": {"op": "all", "args": [
      {"op": "all_obligations_disposed"},
      {"op": "fact_equals", "key": "example:audit_closed", "value": true}]},
    "roles": [
      {"id": "example:auditor", "entity_type": "example:official", "required_fact": "example:ledger_location",
       "hold": {"refuses": ["example:dismiss", "*"], "reason": "must finish the audit"}},
      {"id": "example:clerk"},
      {"id": "example:chair", "entity_type": "example:official", "mode": "fixed", "entity": "person:chair"},
      {"id": "example:subject", "entity_type": "example:office", "mode": "context", "context_key": "office_id"}
    ],
    "nodes": [
      {"id": "example:notice", "kind": "observe", "policy": "observational", "arc_id": "example:books",
       "eligibility": {"op": "any", "args": [
         {"op": "event_occurred", "event_type": "example:ledger_opened"},
         {"op": "not", "arg": {"op": "event_within", "event_type": "example:ledger_sealed", "ticks": 3}},
         {"op": "tick_at_least", "tick": 4},
         {"op": "lit", "value": "unknown"}]},
       "exclusion_keys": ["audit:start"],
       "outcomes": [{"id": "noticed", "order": 1, "effects": [
         {"type": "open_obligation", "obligation": "example:answer_for_the_ledger"},
         {"type": "set_gate", "gate": "example:audit_open"},
         {"type": "adjust_urgency", "node": "example:question", "delta": 5}]}]},
      {"id": "example:question", "kind": "host_task", "roles": ["example:auditor", "example:clerk"],
       "visibility_policy": "example:staff_only",
       "eligibility": {"op": "all", "args": [
         {"op": "available", "role": "example:clerk"},
         {"op": "gate_active", "gate_id": "example:audit_open"},
         {"op": "attr_equals", "role": "example:clerk", "key": "example:on_duty", "value": true},
         {"op": "knows", "observer": "example:clerk", "fact": "example:ledger_location"},
         {"op": "relationship_at_least", "source": "example:clerk", "target": "example:auditor",
          "dimension": "example:trust", "value": 40},
         {"op": "obligation_is", "obligation": "example:answer_for_the_ledger", "status": "open"},
         {"op": "latest_obligation_is", "obligation": "example:answer_for_the_ledger", "status": "open"}]},
       "start_effects": [
         {"type": "request_host_task", "task": "example:interview", "parameters": {"about": "example:ledger_location"}},
         {"type": "clear_gate", "gate": "example:audit_open"}],
       "outcomes": [
         {"id": "answered", "order": 1, "when": {"op": "request_result_is", "value": "completed"},
          "effects": [
            {"type": "request_world_action", "action": "example:file_report", "actor": "example:auditor",
             "parameters": {"fact": "example:ledger_location"}},
            {"type": "establish_assertion", "proposition": "example:ledger_examined", "perspective": "board"},
            {"type": "dispose_obligation", "obligation": "example:answer_for_the_ledger", "disposition": "answered"}]},
         {"id": "silent", "order": 2, "when": {"op": "all", "args": [
            {"op": "request_result_is", "value": "failed"},
            {"op": "not", "arg": {"op": "knows", "observer": "example:auditor", "fact": "example:ledger_location"}},
            {"op": "fact_equals", "key": "example:office_closed", "value": true}]},
          "effects": [{"type": "supersede_assertion", "old": "example:ledger_examined", "new": "example:ledger_withheld"}]}]},
      {"id": "example:publish", "kind": "disclose",
       "eligibility": {"op": "all", "args": [
         {"op": "has_assertion", "proposition": "example:ledger_examined"},
         {"op": "outcome_is", "node": "example:question", "outcome": "answered"},
         {"op": "not", "arg": {"op": "disclosed", "audience": "audience:board", "content": "example:audit_findings"}}]},
       "start_effects": [{"type": "request_disclosure", "audience": "audience:board", "content": "example:audit_findings"}],
       "outcomes": [{"id": "published", "order": 1, "when": {"op": "request_result_is", "value": "completed"}}]}
    ],
    "edges": [{"id": "example:notice_before_question", "source": "example:notice", "target": "example:question",
               "kind": "requires", "source_outcome": "noticed"}],
    "constraints": [
      {"id": "example:not_during_recess", "target_node": "example:question", "reason_code": "IN_RECESS",
       "condition": {"op": "fact_equals", "key": "example:in_recess", "value": true}},
      {"id": "example:not_while_sealed",
       "condition": {"op": "event_within", "event_type": "example:ledger_sealed", "ticks": 1}}],
    "obligations": [{"id": "example:answer_for_the_ledger", "open_on": "example:notice",
                     "permitted_dispositions": ["answered"],
                     "escalation": [{"id": "late", "after_ticks": 5, "urgency_delta": 10,
                                     "target_node": "example:question", "activate_gate": "example:overdue"}]}],
    "outcome_groups": [{"id": "example:audit_end", "members": [{"node": "example:question", "outcome": "answered"}]}]
  }}
}"#;

/// The names the audit takes from whoever fills the world slot.
const AUDIT_NAMES: &[(&str, &str)] = &[
    ("entity_type", "example:official"),
    ("entity_type", "example:office"),
    ("entity_type", "individual"),
    ("attribute", "example:on_duty"),
    ("relationship", "example:trust"),
    ("predicate", "example:audit_closed"),
    ("predicate", "example:ledger_location"),
    ("predicate", "example:office_closed"),
    ("predicate", "example:in_recess"),
    ("event", "example:ledger_opened"),
    ("event", "example:ledger_sealed"),
    ("action", "example:dismiss"),
    ("action", "example:interview"),
    ("action", "example:file_report"),
    ("action", "core:place_hold"),
    ("action", "core:release_hold"),
    ("observer_policy", "example:staff_only"),
];

const AUDIT_USES: &[Use] = &[
    // The graph's completion condition.
    ("predicate", "example:audit_closed", "graphs/example:audit"),
    // Roles: the type of entity, the fact its holder must know, and what a hold asks of the world.
    ("entity_type", "example:official", "graphs/example:audit/roles/example:auditor"),
    ("predicate", "example:ledger_location", "graphs/example:audit/roles/example:auditor"),
    ("action", "example:dismiss", "graphs/example:audit/roles/example:auditor"),
    ("action", "core:place_hold", "graphs/example:audit/roles/example:auditor"),
    ("action", "core:release_hold", "graphs/example:audit/roles/example:auditor"),
    ("entity_type", "example:official", "graphs/example:audit/roles/example:chair"),
    // A role that names no entity type is given the loader's default.
    ("entity_type", "individual", "graphs/example:audit/roles/example:clerk"),
    ("entity_type", "example:office", "graphs/example:audit/roles/example:subject"),
    // Nodes: conditions, requests and visibility. A name a node uses twice is listed once for it.
    ("event", "example:ledger_opened", "graphs/example:audit/nodes/example:notice"),
    ("event", "example:ledger_sealed", "graphs/example:audit/nodes/example:notice"),
    ("observer_policy", "public", "graphs/example:audit/nodes/example:notice"),
    ("action", "core:disclose", "graphs/example:audit/nodes/example:publish"),
    ("observer_policy", "public", "graphs/example:audit/nodes/example:publish"),
    ("attribute", "example:on_duty", "graphs/example:audit/nodes/example:question"),
    ("predicate", "example:ledger_location", "graphs/example:audit/nodes/example:question"),
    ("relationship", "example:trust", "graphs/example:audit/nodes/example:question"),
    ("action", "example:interview", "graphs/example:audit/nodes/example:question"),
    ("action", "example:file_report", "graphs/example:audit/nodes/example:question"),
    ("predicate", "example:office_closed", "graphs/example:audit/nodes/example:question"),
    ("observer_policy", "example:staff_only", "graphs/example:audit/nodes/example:question"),
    // Constraints.
    ("predicate", "example:in_recess", "graphs/example:audit/constraints/example:not_during_recess"),
    ("event", "example:ledger_sealed", "graphs/example:audit/constraints/example:not_while_sealed"),
];

fn audit() -> Value {
    json::parse(AUDIT).unwrap()
}

#[test]
fn every_place_a_pack_can_name_a_shared_symbol_is_collected_with_its_kind() {
    let pack = omen::load::content_pack(&audit()).unwrap();
    assert!(OmenDomain::validate_content(&pack).valid, "{:?}", OmenDomain::validate_content(&pack).diagnostics);
    each_missing_name_is_reported_where_it_is_used(&pack, AUDIT_NAMES, AUDIT_USES);

    // The seven kinds a pack can name, each taken away above at least once.
    let kinds: BTreeSet<&str> = AUDIT_USES.iter().map(|u| u.0).collect();
    assert_eq!(kinds, BTreeSet::from(["action", "attribute", "entity_type", "event", "observer_policy", "predicate", "relationship"]));

    // The narrative's own names, the identifiers of entities and audiences, and provider capabilities are not
    // shared symbols: none of them is listed, under any kind.
    let private = [
        "example:audit",
        "example:books",
        "example:auditor",
        "example:clerk",
        "example:notice",
        "example:question",
        "noticed",
        "answered",
        "example:answer_for_the_ledger",
        "example:audit_open",
        "example:overdue",
        "audit:start",
        "example:ledger_examined",
        "example:ledger_withheld",
        "example:audit_findings",
        "example:audit_end",
        "example:notice_before_question",
        "example:not_during_recess",
        "IN_RECESS",
        "board",
        "late",
        "audience:board",
        "person:chair",
        "office_id",
        "state.query",
        "history.read",
        "completed",
        "open",
        "*",
    ];
    for r in pack.references() {
        assert!(!private.contains(&r.id.as_str()), "{} {} at {} is not a shared name", r.kind.as_str(), r.id, r.at);
    }

    // A graph lists the same uses as the pack that holds it.
    assert_eq!(pack.graphs["example:audit"].references(), pack.references());
}

#[test]
fn a_definition_built_in_code_is_collected_like_one_loaded_from_data() {
    // A pack built in code carries a node's invalidation rule as one loaded from data does.
    let mut pack = scenario::inquiry_pack();
    let graph = pack.graphs.get_mut("example:inquiry").unwrap();
    graph.nodes.get_mut("example:close_inquiry").unwrap().invalidation = Some(omen::InvalidationRule::new(CondExpr::EventOccurred { event_type: "example:inquiry_abandoned".into() }));
    let at_close: Vec<(&str, String)> = pack.references().into_iter().filter(|r| r.at.ends_with("/nodes/example:close_inquiry")).map(|r| (r.kind.as_str(), r.id)).collect();
    assert_eq!(at_close, [("event", "example:inquiry_abandoned".to_string()), ("observer_policy", "public".to_string())]);

    // A second graph in the pack is listed under its own name.
    let mut other = omen::GraphDef::new("example:appeal", 1);
    other.completion_condition = CondExpr::WorldFactEquals { key: "example:appeal_heard".into(), value: true.into() };
    pack.add_graph(other);
    let first: Vec<(&str, String, String)> = pack.references().into_iter().take(1).map(|r| (r.kind.as_str(), r.id, r.at)).collect();
    assert_eq!(first, [("predicate", "example:appeal_heard".to_string(), "graphs/example:appeal".to_string())]);
    assert_eq!(pack.references().len(), 1 + INQUIRY_USES.len() + 1);
}

// ---------------------------------------------------------------- the check at load

#[test]
fn loading_against_a_vocabulary_refuses_a_pack_that_names_what_is_not_defined() {
    // Everything defined: the pack loads, and is the pack that loading without a vocabulary gives.
    let whole = vocabulary_without(AUDIT_NAMES, None);
    let checked = omen::load::content_pack_checked(&audit(), &whole).unwrap();
    let plain = omen::load::content_pack(&audit()).unwrap();
    assert_eq!(checked.manifest_hash(), plain.manifest_hash());
    assert_eq!(checked.references(), plain.references());

    // One name missing: refused, with every place it is used.
    let v = vocabulary_without(AUDIT_NAMES, Some(("predicate", "example:ledger_location")));
    let e = omen::load::content_pack_checked(&audit(), &v).unwrap_err();
    assert_eq!(e.code, ErrorCode::UnknownReference);
    let expected: &[Use] = &[
        ("predicate", "example:ledger_location", "graphs/example:audit/roles/example:auditor"),
        ("predicate", "example:ledger_location", "graphs/example:audit/nodes/example:question"),
    ];
    assert_eq!(e.details.get("unresolved"), Some(&as_details(expected)));
    assert_eq!(e.details.get("pack_id").and_then(Value::as_str), Some("example:audit_pack"));

    // No vocabulary at all behind it: every use is listed, in the pack's order.
    let e = omen::load::content_pack_checked(&audit(), &Vocabulary::new()).unwrap_err();
    assert_eq!(e.code, ErrorCode::UnknownReference);
    assert_eq!(e.details.get("unresolved"), Some(&as_details(AUDIT_USES)));

    // The right name under the wrong kind does not resolve.
    let mut wrong_kind = vocabulary_without(AUDIT_NAMES, Some(("event", "example:ledger_opened")));
    wrong_kind.define(declared(SymbolKind::Action, "example:ledger_opened")).unwrap();
    let e = omen::load::content_pack_checked(&audit(), &wrong_kind).unwrap_err();
    assert_eq!(e.details.get("unresolved"), Some(&as_details(&[("event", "example:ledger_opened", "graphs/example:audit/nodes/example:notice")])));

    // A pack that is not well formed is refused for that, before any name is looked up.
    let e = omen::load::content_pack_checked(&json::parse(r#"{"graphs": {}}"#).unwrap(), &whole).unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidSchema);
}

#[test]
fn a_pack_loads_and_runs_with_no_vocabulary() {
    // Loading is what it was: no vocabulary is asked for, and none of the audit's names is defined anywhere.
    let pack = omen::load::content_pack(&audit()).unwrap();
    assert_eq!((pack.pack_id.as_str(), pack.version.as_str()), ("example:audit_pack", "2"));
    let mut world = ReferenceNarrativeWorld::new("w");
    world.add_entity("person:a", "example:official", true);
    world.add_entity("person:b", "individual", true);
    world.set_belief("person:a", "example:ledger_location", true);
    world.emit_event("example:ledger_opened", Value::map([]));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &world.capabilities()).unwrap();
    let inst = dom.instantiate_graph("example:audit", BTreeMap::new(), "i1").unwrap();
    let epoch = dom.process_epoch(&world, 10).unwrap();
    assert_eq!(epoch.occurrences_selected, 1, "the audit is noticed");
    assert_eq!(dom.instances[&inst].obligations.len(), 2, "by its definition's open_on and by the outcome's effect");
    dom.check_invariants().unwrap();

    // The reference scenario still runs standalone, three ways.
    assert_eq!(scenario::run_path_cooperation().unwrap().get("outcome").and_then(Value::as_str), Some("explained"));
    assert_eq!(scenario::run_path_substitute_witness().unwrap().get("outcome").and_then(Value::as_str), Some("explained"));
    assert_eq!(scenario::run_path_deadline_impossible().unwrap().get("outcome").and_then(Value::as_str), Some("impossible"));
}
