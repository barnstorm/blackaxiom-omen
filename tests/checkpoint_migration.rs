//! Spec 27.3 step 2 and 27.4: "Apply registered migrations to copies of the records." "A migration shall declare
//! source and target versions. Preserve stable IDs, terminal outcomes, and historical event meanings. Map removed
//! definitions to archived definitions or explicit replacement rules. Migrate pending request schemas only when the
//! receiving adapter supports the migration. Validate graph references, reservations, and obligations after
//! migration. Reject an incompatible checkpoint without modifying its source data." Spec 27.1: "Store format and
//! engine versions." OM-R04.T5.
//! Before: the reader accepted format 1 only and had no declared migration; a field a record did not carry was
//! defaulted where it happened to be read; a request's invalid schema version or attempt number was coerced.

use nexus::{json, ErrorCode, Observer, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{
    registered_checkpoint_migrations, scenario, ContentPack, DomainConfig, InstanceStatus, ObligationStatus, OmenDomain, REQUEST_SCHEMA_VERSION,
    CHECKPOINT_FORMAT_VERSION, CHECKPOINT_MIGRATION_1_TO_2, LEGACY_CHECKPOINT_FORMAT_VERSION,
};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------------------- the helpers

fn body<'a>(cp: &'a Value) -> &'a Value {
    cp.get("body").unwrap()
}

fn map(v: &mut Value) -> &mut BTreeMap<nexus::Text, Value> {
    match v {
        Value::Map(m) => m,
        _ => unreachable!("a checkpoint is a map"),
    }
}

/// The envelope with its checksum computed again over its body.
fn sealed(mut cp: Value) -> Value {
    let sum = json::hash(cp.get("body").unwrap());
    map(&mut cp).insert("checksum".into(), sum.as_str().into());
    cp
}

/// The envelope with its body's state hashed again and its checksum sealed.
fn rehashed(mut cp: Value) -> Value {
    let b = cp.get("body").unwrap().clone();
    let sum = json::hash(b.get("state").unwrap());
    map(&mut cp).get_mut("body").map(|b| map(b).insert("state_hash".into(), sum.as_str().into()));
    sealed(cp)
}

/// The same checkpoint labelled with another format version.
fn versioned(cp: &Value, version: i64) -> Value {
    let mut v = cp.clone();
    map(&mut v).get_mut("body").map(|b| map(b).insert("format_version".into(), version.into()));
    sealed(v)
}

/// What the engine left unsaid in checkpoint format 1, as a format-1 writer wrote this checkpoint: the body names no
/// engine version, migration ledger or request schema, and a record carries no attempt number. The earliest writer
/// also carried no traces, no matched event sequence, and no request binding references, expected provider revision
/// or record schema; an obligation's priority and an instance's blocked groups were written only when set.
fn as_format_1(cp: &Value, earliest: bool) -> Value {
    let mut v = cp.clone();
    let mut b = cp.get("body").unwrap().clone();
    {
        let bm = map(&mut b);
        bm.insert("format_version".into(), LEGACY_CHECKPOINT_FORMAT_VERSION.into());
        for key in ["engine_version", "migrations", "request_schema_version"] {
            bm.remove(key);
        }
        if earliest {
            bm.remove("traces");
        }
        let mut state = bm.get("state").unwrap().clone();
        {
            let sm = map(&mut state);
            if let Some(outbox) = sm.get_mut("outbox") {
                for r in map(outbox).values_mut() {
                    let rm = map(r);
                    rm.remove("attempt");
                    if earliest {
                        for key in ["binding_references", "expected_provider_revision", "schema_version"] {
                            rm.remove(key);
                        }
                    }
                }
            }
            if let Some(instances) = sm.get_mut("instances") {
                for i in map(instances).values_mut() {
                    let im = map(i);
                    im.remove("blocked_milestones");
                    if let Some(Value::List(obligations)) = im.get_mut("obligations") {
                        for o in obligations {
                            if map(o).get("priority") == Some(&0.into()) {
                                map(o).remove("priority");
                            }
                        }
                    }
                    if earliest {
                        if let Some(Value::List(events)) = im.get_mut("matched_events") {
                            for e in events {
                                map(e).remove("sequence");
                            }
                        }
                    }
                }
            }
        }
        bm.insert("state".into(), state);
    }
    map(&mut v).insert("body".into(), b);
    rehashed(v)
}

/// The checkpoint with one field of the first record under the state's key changed, hashed and sealed again.
fn with_record(cp: &Value, key: &str, field: &str, value: Value) -> Value {
    let mut v = cp.clone();
    let mut b = cp.get("body").unwrap().clone();
    let mut state = b.get("state").unwrap().clone();
    let rec = map(&mut state).get_mut(key).and_then(|m| map(m).values_mut().next()).expect("a record");
    map(rec).insert(field.into(), value);
    map(&mut b).insert("state".into(), state);
    map(&mut v).insert("body".into(), b);
    rehashed(v)
}

/// The refusal of what was refused (it prints no accepted value).
fn refused<T>(r: nexus::Result<T>) -> nexus::NexusError {
    match r {
        Ok(_) => panic!("accepted what must be refused"),
        Err(e) => e,
    }
}

// --------------------------------------------------------------------------------- a graph with everything

/// A graph using v1 parts only: roles of three modes and two scopes, a repeat limit per binding, a consuming event
/// trigger, seven edge kinds with an instance scope and a correlation, a hard constraint, an obligation opened by its
/// node and escalated, an urgency adjustment, a timeout with its outcome, and a required outcome group with its scope
/// and fallback.
fn graph_json() -> String {
    r#"{
  "id": "t:g", "arcs": ["t:a", "t:b"],
  "roles": [
    {"id": "t:who", "entity_type": "individual", "mode": "context", "context_key": "who"},
    {"id": "t:helper", "entity_type": "individual", "binding_scope": "arc", "distinct_from": ["t:who"]},
    {"id": "t:heir", "entity_type": "individual", "mode": "inherited", "from_node": "t:ask", "from_role": "t:who"}
  ],
  "nodes": [
    {"id": "t:open", "kind": "observe", "priority": 50, "eligibility": {"op": "event_occurred", "event_type": "t:start"},
     "outcomes": [{"id": "opened", "order": 1, "effects": [
        {"type": "establish_assertion", "proposition": "t:open", "perspective": "narrator"},
        {"type": "adjust_urgency", "node": "t:ask", "delta": 1}]}]},
    {"id": "t:note", "kind": "narrative", "priority": 45, "eligibility": {"op": "event_matched", "event_type": "t:note", "consume": "t:notes"},
     "outcomes": [{"id": "noted", "order": 1, "effects": []}]},
    {"id": "t:ask", "kind": "world_action", "arc_id": "t:a", "roles": ["t:who", "t:helper"], "priority": 40,
     "eligibility": {"op": "all", "args": [{"op": "available", "role": "t:helper"}, {"op": "fact_equals", "key": "go:ask", "value": true}]},
     "repeat": {"scope": "binding", "key_roles": ["t:helper"], "max_count": 1},
     "start_effects": [{"type": "request_world_action", "action": "t:act", "actor": "t:who", "parameters": {"ask": true}}],
     "timeout_ticks": 5, "timeout_outcome": "refused",
     "outcomes": [{"id": "done", "when": {"op": "request_result_is", "value": "completed"}, "order": 1, "effects": [{"type": "set_gate", "gate": "t:done"}]},
                  {"id": "refused", "when": {"op": "request_result_is", "value": "failed"}, "order": 2, "effects": []}]},
    {"id": "t:report", "kind": "disclose", "arc_id": "t:b", "priority": 30, "eligibility": {"op": "gate_active", "gate_id": "t:done"},
     "start_effects": [{"type": "request_disclosure", "audience": "t:aud", "content": "t:doc", "parameters": {}}],
     "outcomes": [{"id": "published", "when": {"op": "request_result_is", "value": "completed"}, "order": 1, "effects": []}]},
    {"id": "t:settle", "kind": "narrative", "arc_id": "t:b", "priority": 20, "eligibility": {"op": "disclosed", "audience": "t:aud", "content": "t:doc"},
     "outcomes": [{"id": "settled", "order": 1, "effects": [{"type": "dispose_obligation", "obligation": "t:debt", "disposition": "settled", "status": "fulfilled"}]}]},
    {"id": "t:review", "kind": "narrative", "roles": ["t:heir"], "priority": 10,
     "eligibility": {"op": "all", "args": [{"op": "outcome_is", "node": "t:ask", "outcome": "done"}, {"op": "has_assertion", "proposition": "t:open"}]},
     "outcomes": [{"id": "reviewed", "order": 1, "effects": [{"type": "supersede_assertion", "old": "t:open", "new": "t:closed", "perspective": "narrator"}]}]}
  ],
  "edges": [
    {"id": "t:e_req", "kind": "requires", "source": "t:open", "target": "t:ask", "source_outcome": "opened"},
    {"id": "t:e_en", "kind": "enables", "source": "t:ask", "target": "t:report", "source_outcome": "done", "token": "t:done"},
    {"id": "t:e_esc", "kind": "escalates", "source": "t:open", "target": "t:ask", "source_outcome": "opened", "urgency_delta": 5},
    {"id": "t:e_susp", "kind": "suspends", "source": "t:open", "target": "t:review", "source_outcome": "opened", "token": "t:wait"},
    {"id": "t:e_res", "kind": "resumes", "source": "t:report", "target": "t:review", "source_outcome": "published", "token": "t:wait"},
    {"id": "t:e_rec", "kind": "recontextualizes", "source": "t:settle", "target": "t:review", "source_outcome": "settled", "token": "t:settled", "instance_scope": "graph"},
    {"id": "t:e_ex", "kind": "excludes", "source": "t:report", "target": "t:review", "source_outcome": "published", "binding_correlation": "any"}
  ],
  "constraints": [{"id": "t:c", "target_node": "t:review", "condition": {"op": "fact_equals", "key": "t:block", "value": true}, "hard": true, "reason_code": "T_BLOCKED"}],
  "obligations": [{"id": "t:debt", "open_on": "t:open", "permitted_dispositions": ["settled", "waived"], "deadline_ticks": 4,
                   "escalation": [{"id": "t:esc", "after_ticks": 2, "urgency_delta": 5, "target_node": "t:ask"}], "closure_required": true}],
  "outcome_groups": [{"id": "t:end", "min_count": 1, "max_count": 1, "members": [{"node": "t:settle", "outcome": "settled"}],
                      "resolution_scope": "instance", "fallback": "record"}]
}"#
    .to_string()
}

/// The graph as a pack at content schema version 1 (the version omitted) or 2 (declared).
fn pack(schema: u8) -> ContentPack {
    let graph = json::parse(&graph_json()).unwrap();
    let mut v = Value::map([
        ("pack_id".into(), "t:pack".into()),
        ("version".into(), "1".into()),
        ("required_capabilities".into(), Value::List(vec!["state.query".into(), "history.read".into(), "action.submit".into(), "presentation.disclose".into()])),
        ("graphs".into(), Value::Map(BTreeMap::from([("t:g".into(), graph)]).into())),
    ]);
    if schema == 2 {
        map(&mut v).insert("schema_version".into(), 2.into());
    }
    let p = omen::load::content_pack(&v).expect("the graph loads");
    let report = OmenDomain::validate_content(&p);
    assert!(report.valid, "{:?}", report.diagnostics);
    p
}

fn people() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("w");
    for p in ["person:a", "person:b", "person:c"] {
        w.add_entity(p, "individual", true);
    }
    w
}

struct Run {
    w: ReferenceNarrativeWorld,
    dom: OmenDomain,
    inst: String,
}

impl Run {
    fn new(p: &ContentPack, id: &str) -> Self {
        let mut w = people();
        w.emit_event("t:start", Value::map([]));
        w.emit_event("t:note", Value::map([("n".into(), 1.into())]));
        w.emit_event("t:note", Value::map([("n".into(), 2.into())]));
        let mut dom = OmenDomain::create_domain(DomainConfig::new(id, "w", 1), p.clone(), &w.capabilities()).unwrap();
        let inst = dom.instantiate_graph("t:g", BTreeMap::from([("who".into(), "person:a".into())]), "cmd:start").unwrap();
        let mut run = Run { w, dom, inst };
        run.epoch();
        run
    }

    /// One tick and one epoch, through the public entry point a host calls.
    fn epoch(&mut self) {
        self.w.advance_tick(1);
        self.dom.process_epoch(&self.w, 10).unwrap();
        self.dom.check_invariants().unwrap();
    }

    fn input(&mut self, cmd: &str, kind: &str, payload: Value) {
        self.dom.submit_input(cmd, kind, None, payload).unwrap();
        self.dom.check_invariants().unwrap();
    }

    fn request_of(&self, node: &str) -> omen::ExternalRequest {
        let occ = self.dom.instances[&self.inst].occurrences.values().find(|o| o.node_id == node).unwrap();
        self.dom.outbox[&occ.request_ids[0]].clone()
    }

    /// The story so far: open (which suspends review and escalates ask), the notes taken, ask in flight.
    fn to_ask_in_flight(id: &str) -> Self {
        let p = pack(1);
        let mut run = Run::new(&p, id);
        run.w.set_fact("go:ask", true.into());
        run.epoch();
        assert_eq!(run.request_of("t:ask").status, omen::RequestStatus::Pending);
        run
    }

    /// The rest of the story: ask done, the findings disclosed, the debt settled, the group met.
    fn to_the_end(&mut self) {
        let r = self.request_of("t:ask");
        self.input("cmd:ask", "core:record_task_result", Value::map([("request_id", r.request_id.as_str().into()), ("status", "completed".into())]));
        self.epoch();
        let r = self.request_of("t:report");
        self.input("cmd:ack", "core:acknowledge_disclosure", Value::map([("request_id", r.request_id.as_str().into())]));
        self.epoch();
        assert_eq!(self.dom.instances[&self.inst].status, InstanceStatus::Resolved, "settled disposed of the debt and met the group");
    }
}

// --------------------------------------------------------- the declared migration, format 1 to the current format

#[test]
fn one_migration_is_declared_from_format_1_to_the_current_format_and_a_fresh_checkpoint_names_what_it_is() {
    let all = registered_checkpoint_migrations();
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].id, all[0].from, all[0].to), (CHECKPOINT_MIGRATION_1_TO_2, LEGACY_CHECKPOINT_FORMAT_VERSION, CHECKPOINT_FORMAT_VERSION));
    let _: fn(&Value) -> nexus::Result<Value> = all[0].transform;
    assert_eq!((LEGACY_CHECKPOINT_FORMAT_VERSION, CHECKPOINT_FORMAT_VERSION), (1, 2));

    let run = Run::to_ask_in_flight("d");
    let cp = run.dom.export_checkpoint();
    assert_eq!(body(&cp).get("format_version"), Some(&CHECKPOINT_FORMAT_VERSION.into()));
    assert_eq!(body(&cp).get("engine_version"), Some(&env!("CARGO_PKG_VERSION").into()));
    assert_eq!(body(&cp).get("migrations"), Some(&Value::List(vec![])), "a state exported as it ran has had no migration");
    assert_eq!(body(&cp).get("request_schema_version"), Some(&(REQUEST_SCHEMA_VERSION as i64).into()));
    // Already current: the same checkpoint, and nothing is copied into a different one.
    assert_eq!(json::encode(&OmenDomain::migrate_checkpoint(&cp).unwrap()), json::encode(&cp));
}

#[test]
fn a_format_1_checkpoint_is_migrated_to_the_current_format_and_its_semantic_state_is_what_the_current_one_holds() {
    let run = Run::to_ask_in_flight("d");
    let current = run.dom.export_checkpoint();
    let trace_id = run.dom.instances[&run.inst].occurrences.values().next().unwrap().occurrence_id.clone();
    assert!(run.dom.explain_selection(&trace_id).is_some(), "the run kept its traces");

    // What a late format-1 writer wrote: the same records with their attempt numbers, the ledger and the version unsaid.
    let late = as_format_1(&current, false);
    assert_eq!(body(&late).get("format_version"), Some(&1.into()));
    assert!(body(&late).get("engine_version").is_none() && body(&late).get("migrations").is_none());
    assert_ne!(body(&late).get("state"), body(&current).get("state"), "the attempt number is not carried");
    let before = json::encode(&late);
    let migrated = OmenDomain::migrate_checkpoint(&late).unwrap();
    assert_eq!(json::encode(&late), before, "the source is not modified");
    assert_eq!(body(&migrated).get("format_version"), Some(&CHECKPOINT_FORMAT_VERSION.into()));
    assert_eq!(body(&migrated).get("migrations"), Some(&Value::List(vec![CHECKPOINT_MIGRATION_1_TO_2.into()])));
    assert_eq!(body(&migrated).get("engine_version"), Some(&env!("CARGO_PKG_VERSION").into()));
    assert_eq!(body(&migrated).get("request_schema_version"), Some(&1.into()));
    // The state is the one the current format writes for the same run, field for field, and hashes the same.
    assert_eq!(body(&migrated).get("state"), body(&current).get("state"));
    assert_eq!(body(&migrated).get("state_hash"), body(&current).get("state_hash"));
    assert_eq!(body(&migrated).get("journal"), body(&current).get("journal"), "historical event meanings are carried as they are");
    for key in ["domain_id", "world_id", "content_hash", "traces"] {
        assert_eq!(body(&migrated).get(key), body(&current).get(key), "{key}");
    }

    // The restore a host calls takes the format-1 checkpoint itself: the migration is applied to a copy, and what is
    // restored is the run that was saved, record for record.
    let mut back = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(1), &run.w.capabilities()).unwrap();
    back.restore_checkpoint(&late).unwrap();
    assert_eq!(json::encode(&late), before);
    assert_eq!(back.state_hash(), run.dom.state_hash());
    assert_eq!(back.instances, run.dom.instances);
    assert_eq!(back.outbox, run.dom.outbox);
    assert_eq!(back.journal, run.dom.journal);
    assert_eq!(back.reservations, run.dom.reservations);
    assert_eq!(json::encode(&back.export_checkpoint()), json::encode(&current), "saved again, it is the checkpoint the current format writes");

    // What the earliest format-1 writer left unsaid is read as what it means: no sequence (first in the order kept),
    // no binding references, no expected provider revision, no traces; everything else the same.
    let early = as_format_1(&current, true);
    let mut earliest = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(1), &run.w.capabilities()).unwrap();
    earliest.restore_checkpoint(&early).unwrap();
    let mut as_read = run.dom.clone();
    let request = as_read.outbox.values_mut().next().unwrap();
    assert!(request.binding_references.len() == 2 && request.expected_provider_revision.is_some(), "the current format carries them");
    request.binding_references.clear();
    request.expected_provider_revision = None;
    let mut sequences = Vec::new();
    for i in as_read.instances.values_mut() {
        for e in i.matched_events.iter_mut() {
            sequences.push(e.sequence);
            e.sequence = 0;
        }
    }
    assert!(!sequences.is_empty() && sequences.iter().all(|s| *s > 0), "the events were recorded at their world sequences {sequences:?}; the earliest writer kept none");
    assert_eq!(earliest.instances, as_read.instances);
    assert_eq!(earliest.outbox, as_read.outbox);
    assert_eq!(earliest.journal, as_read.journal);
    assert!(earliest.explain_selection(&trace_id).is_none(), "no traces were carried, so none are restored");
    let pending = earliest.read_pending_requests(Some("world"));
    assert_eq!((pending[0].attempt, pending[0].schema_version, pending[0].binding_references.len(), pending[0].expected_provider_revision.as_deref()), (1, REQUEST_SCHEMA_VERSION, 0, None));
}

#[test]
fn a_run_restored_from_a_format_1_checkpoint_goes_on_exactly_as_the_unbroken_run() {
    let mut unbroken = Run::to_ask_in_flight("d");
    let saved = unbroken.dom.export_checkpoint();
    let late = as_format_1(&saved, false);
    let early = as_format_1(&saved, true);
    let mut from_late = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(1), &unbroken.w.capabilities()).unwrap();
    from_late.restore_checkpoint(&late).unwrap();
    let mut from_early = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(1), &unbroken.w.capabilities()).unwrap();
    from_early.restore_checkpoint(&early).unwrap();
    let mut w1 = unbroken.w.clone();
    let mut w2 = unbroken.w.clone();
    // The host reads the pending request from the restored domain and answers it, as for a run that never stopped.
    let continued = |dom: &mut OmenDomain, w: &mut ReferenceNarrativeWorld| {
        let r = dom.read_pending_requests(Some("world")).remove(0);
        assert_eq!(r.action_type, "t:act");
        dom.submit_input("cmd:ask", "core:record_task_result", None, Value::map([("request_id", r.request_id.as_str().into()), ("status", "completed".into())])).unwrap();
        w.advance_tick(1);
        dom.process_epoch(w, 10).unwrap();
        let r = dom.read_pending_requests(Some("disclosure")).remove(0);
        dom.submit_input("cmd:ack", "core:acknowledge_disclosure", None, Value::map([("request_id", r.request_id.as_str().into())])).unwrap();
        w.advance_tick(1);
        dom.process_epoch(w, 10).unwrap();
        dom.check_invariants().unwrap();
        assert_eq!(dom.read_pending_requests(None).len(), 0, "{:?}", dom.read_pending_requests(None));
    };
    unbroken.to_the_end();
    continued(&mut from_late, &mut w1);
    continued(&mut from_early, &mut w2);
    assert_eq!(unbroken.dom.instances[&unbroken.inst].status, InstanceStatus::Resolved);
    assert_eq!(from_late.instances[&unbroken.inst].status, InstanceStatus::Resolved);
    assert_eq!(from_late.state_hash(), unbroken.dom.state_hash(), "from the late format-1 checkpoint: the same run");
    assert_eq!(from_late.instances, unbroken.dom.instances);
    assert_eq!(from_late.journal, unbroken.dom.journal);
    // From the earliest one: the same story, with the request's binding references and expected revision unsaid.
    let mut as_read = unbroken.dom.clone();
    let request = as_read.outbox.values_mut().find(|r| r.action_type == "t:act").unwrap();
    request.binding_references.clear();
    request.expected_provider_revision = None;
    for i in as_read.instances.values_mut() {
        for e in i.matched_events.iter_mut() {
            e.sequence = 0;
        }
    }
    assert_eq!(from_early.instances, as_read.instances);
    assert_eq!(from_early.journal, as_read.journal);
    assert_eq!(from_early.outbox.len(), as_read.outbox.len());
}

// ------------------------------------------------------------------- checkpoints the format-1 engine wrote

/// The two files were written by the engine at commit f76f035, in checkpoint format 1, from the reference scenario
/// as it ran then (BA-CAR-002 fix round 2, before format 2 existed): one mid-run with the report's request pending,
/// one after the deadline resolved the inquiry as impossible. The hashes are what that engine printed for their
/// states when it wrote them.
const MIDRUN: (&str, &str) = ("tests/fixtures/checkpoint_format1_inquiry_midrun.json", "d7562d13a8ef3accfd3950bc55f41016c10b4aabe5ad21dad2652fa616261a30");
const IMPOSSIBLE: (&str, &str) = ("tests/fixtures/checkpoint_format1_inquiry_impossible.json", "1abf2ea75bb42f82fee9e5cb6ec1c8a10bb97fdfb8039d1f40d9d08eade68baa");

fn inquiry_world() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("inquiry_world");
    w.add_entity("person:reviewer", "individual", true);
    for p in ["person:w1", "person:w2", "person:w3"] {
        w.add_entity(p, "individual", true);
    }
    for p in ["person:w1", "person:w2", "person:w3"] {
        w.set_belief(p, "example:report_location", true);
        w.set_relationship(p, "person:reviewer", "example:trust", 80);
    }
    w.emit_event("example:review_requested", Value::map([]));
    w
}

fn read(path: &str) -> Value {
    json::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn the_checkpoints_the_format_1_engine_wrote_restore_through_the_declared_migration_with_the_state_that_engine_hashed() {
    for (path, recorded) in [MIDRUN, IMPOSSIBLE] {
        let cp = read(path);
        let b = body(&cp);
        assert_eq!(b.get("format_version"), Some(&1.into()), "{path}");
        assert!(b.get("engine_version").is_none() && b.get("migrations").is_none(), "{path} is a format-1 body");
        assert_eq!(b.get("state_hash"), Some(&recorded.into()), "{path}: the hash the format-1 engine recorded");
        let migrated = OmenDomain::migrate_checkpoint(&cp).unwrap();
        assert_eq!(body(&migrated).get("format_version"), Some(&CHECKPOINT_FORMAT_VERSION.into()));
        assert_eq!(body(&migrated).get("migrations"), Some(&Value::List(vec![CHECKPOINT_MIGRATION_1_TO_2.into()])));
        // Stable ids, terminal outcomes and the journal are carried as they are.
        assert_eq!(body(&migrated).get("journal"), b.get("journal"));
        for key in ["domain_id", "world_id", "content_hash"] {
            assert_eq!(body(&migrated).get(key), b.get(key), "{path} {key}");
        }
        let ids = |v: &Value| -> Vec<String> { v.get("instances").and_then(Value::as_map).map(|m| m.keys().map(|k| k.to_string()).collect()).unwrap_or_default() };
        assert_eq!(ids(body(&migrated).get("state").unwrap()), ids(b.get("state").unwrap()));
        let statuses = |v: &Value| -> Vec<String> {
            v.get("instances").and_then(Value::as_map).map(|m| m.values().map(|i| i.get("status").and_then(Value::as_str).unwrap().to_string()).collect()).unwrap_or_default()
        };
        assert_eq!(statuses(body(&migrated).get("state").unwrap()), statuses(b.get("state").unwrap()));
    }
}

#[test]
fn a_format_1_checkpoint_of_content_whose_hash_an_earlier_engine_gave_restores_when_that_hash_is_accepted() {
    let cp = read(MIDRUN.0);
    let content_hash = body(&cp).get("content_hash").and_then(Value::as_str).unwrap().to_string();
    let w = inquiry_world();
    let caps = w.capabilities();
    // The definitions are the reference scenario's, unchanged; a definition's hash is over its derived form, and this
    // release changed that form (edges and outcome groups gained declared fields), so the checkpoint names a content
    // hash this engine no longer computes. Unaccepted, it is other content, as before.
    let plain = OmenDomain::create_domain(DomainConfig::new("dom:1", "inquiry_world", 1), scenario::inquiry_pack(), &caps).unwrap();
    assert_ne!(plain.content.manifest_hash(), content_hash);
    let mut dom = OmenDomain::create_domain(DomainConfig::new("dom:1", "inquiry_world", 1), scenario::inquiry_pack(), &caps).unwrap();
    let before = dom.state_hash();
    let err = dom.restore_checkpoint(&cp).unwrap_err();
    assert_eq!(err.code, ErrorCode::IncompatibleVersion, "{err}");
    assert!(err.message.contains("other content"), "{err}");
    assert_eq!(dom.state_hash(), before);

    // Accepted as an earlier hash of the same content, the checkpoint restores through the migration, and the state
    // is the one the format-1 engine hashed, under the hash it recorded the content with.
    let mut cfg = DomainConfig::new("dom:1", "inquiry_world", 1);
    cfg.archived_references.accepted_content_hashes.insert(content_hash.clone());
    let mut restored = OmenDomain::create_domain(cfg, scenario::inquiry_pack(), &caps).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    restored.check_invariants().unwrap();
    let mut state = restored.canonical_state();
    assert_eq!(state.get("content_hash").and_then(Value::as_str), Some(scenario::inquiry_pack().manifest_hash().as_str()), "the state is now recorded under this engine's content hash");
    // Migration 1>2 backfills spec 17/18 opening_event_id and creation_event_id from the format-1 journal.
    let inst_m = restored.instances.values().next().unwrap();
    assert_eq!(inst_m.obligations.values().next().unwrap().opening_event_id.as_deref(), Some("cng:event:3"));
    assert_eq!(inst_m.assertions.values().next().unwrap().creation_event_id.as_deref(), Some("cng:event:4"));
    // Stripping only those two newly migrated fields and swapping the earlier content_hash reproduces MIDRUN.1 bit-for-bit.
    map(&mut state).insert("content_hash".into(), content_hash.into());
    if let Some(Value::Map(insts)) = map(&mut state).get_mut("instances") {
        for iv in insts.values_mut() {
            if let Some(Value::List(obs)) = map(iv).get_mut("obligations") {
                for o in obs { map(o).remove("opening_event_id"); }
            }
            if let Some(Value::List(as_)) = map(iv).get_mut("assertions") {
                for a in as_ { map(a).remove("creation_event_id"); }
            }
        }
    }
    assert_eq!(json::hash(&state), MIDRUN.1, "everything but the content hash and backfilled event refs is the state the format-1 engine hashed");
    let inst = restored.instances.values().next().unwrap();
    assert_eq!(inst.obligations.values().next().unwrap().status, ObligationStatus::Open);
    let pending = restored.read_pending_requests(Some("world"));
    assert_eq!((pending.len(), pending[0].action_type.as_str(), pending[0].binding_references.len(), pending[0].expected_provider_revision.is_some()), (1, "example:share_report", 2, true));
}

#[test]
fn a_run_resumed_from_the_format_1_engine_checkpoint_ends_where_the_run_that_never_stopped_ends() {
    // Cooperation succeeds from the saved mid-run state: the same end as the scenario's cooperation path, hash for hash.
    let cp = read(MIDRUN.0);
    let content_hash = body(&cp).get("content_hash").and_then(Value::as_str).unwrap().to_string();
    let mut cfg = DomainConfig::new("dom:1", "inquiry_world", 1);
    cfg.archived_references.accepted_content_hashes.insert(content_hash);
    let w = inquiry_world();
    let mut resumed = OmenDomain::create_domain(cfg, scenario::inquiry_pack(), &w.capabilities()).unwrap();
    resumed.restore_checkpoint(&cp).unwrap();
    let r = resumed.read_pending_requests(Some("world")).remove(0);
    resumed.submit_input("cmd:reveal_done", "core:record_task_result", None, Value::map([("request_id", r.request_id.as_str().into()), ("status", "completed".into())])).unwrap();
    resumed.process_epoch(&w, 10).unwrap();
    let d = resumed.read_pending_requests(Some("disclosure")).remove(0);
    resumed.submit_input("cmd:disc_ack", "core:acknowledge_disclosure", None, Value::map([("request_id", d.request_id.as_str().into())])).unwrap();
    resumed.process_epoch(&w, 10).unwrap();
    resumed.check_invariants().unwrap();
    let inst = resumed.instances.values().next().unwrap();
    assert_eq!((inst.status, inst.terminal_outcome.as_deref()), (InstanceStatus::Resolved, Some("explained")));
    let unbroken = scenario::run_path_cooperation().unwrap();
    assert_eq!(Some(resumed.state_hash().as_str()), unbroken.get("hash").and_then(Value::as_str), "the run that never stopped ends in the same state");

    // The saved impossible path is complete as it was saved, and is the run the scenario's deadline path ends in.
    let cp = read(IMPOSSIBLE.0);
    let content_hash = body(&cp).get("content_hash").and_then(Value::as_str).unwrap().to_string();
    let mut cfg = DomainConfig::new("dom:3", "inquiry_world", 1);
    cfg.archived_references.accepted_content_hashes.insert(content_hash);
    let w = inquiry_world();
    let mut restored = OmenDomain::create_domain(cfg, scenario::inquiry_pack(), &w.capabilities()).unwrap();
    restored.restore_checkpoint(&cp).unwrap();
    restored.check_invariants().unwrap();
    let inst = restored.instances.values().next().unwrap();
    assert_eq!((inst.status, inst.terminal_outcome.as_deref()), (InstanceStatus::Resolved, Some("impossible")));
    let debt = inst.obligations.values().next().unwrap();
    assert_eq!((debt.status, debt.disposition.as_deref(), debt.deadline_expired_tick), (ObligationStatus::Broken, Some("impossible"), Some(20)));
    assert_eq!(debt.opening_event_id.as_deref(), Some("cng:event:3"));
    let mut state = restored.canonical_state();
    map(&mut state).insert("content_hash".into(), body(&cp).get("content_hash").unwrap().clone());
    if let Some(Value::Map(insts)) = map(&mut state).get_mut("instances") {
        for iv in insts.values_mut() {
            if let Some(Value::List(obs)) = map(iv).get_mut("obligations") {
                for o in obs { map(o).remove("opening_event_id"); }
            }
            if let Some(Value::List(as_)) = map(iv).get_mut("assertions") {
                for a in as_ { map(a).remove("creation_event_id"); }
            }
        }
    }
    assert_eq!(json::hash(&state), IMPOSSIBLE.1);
    let unbroken = scenario::run_path_deadline_impossible().unwrap();
    assert_eq!(unbroken.get("outcome").and_then(Value::as_str), Some("impossible"));
}

// ------------------------------------------------------------------------ what is refused, and what stays

#[test]
fn a_checkpoint_of_a_format_no_migration_is_declared_for_is_refused_and_neither_it_nor_the_domain_changes() {
    let run = Run::to_ask_in_flight("d");
    let current = run.dom.export_checkpoint();
    let mut receiver = Run::new(&pack(1), "d");
    for version in [-1i64, 0, 3, 99] {
        let cp = versioned(&current, version);
        let text = json::encode(&cp);
        let err = OmenDomain::migrate_checkpoint(&cp).unwrap_err();
        assert_eq!(err.code, ErrorCode::IncompatibleVersion, "{err}");
        assert!(err.message.contains(&format!("unsupported omen checkpoint format {version}")) && err.message.contains(CHECKPOINT_MIGRATION_1_TO_2), "{err}");
        let before = receiver.dom.state_hash();
        let err = receiver.dom.restore_checkpoint(&cp).unwrap_err();
        assert_eq!(err.code, ErrorCode::IncompatibleVersion, "{err}");
        assert_eq!(receiver.dom.state_hash(), before, "format {version}: the domain is as it was");
        let err = receiver.dom.validate_checkpoint_compatibility(&cp, &receiver.w).unwrap_err();
        assert_eq!(err.code, ErrorCode::IncompatibleVersion);
        assert_eq!(json::encode(&cp), text, "the source is not modified");
    }
}

#[test]
fn a_tampered_or_malformed_record_is_refused_where_the_migration_reads_it_and_nothing_changes() {
    let run = Run::to_ask_in_flight("d");
    let current = run.dom.export_checkpoint();
    let mut receiver = Run::new(&pack(1), "d");
    let before = receiver.dom.state_hash();

    // A format-1 state edited and sealed again, but not hashed again.
    let f1 = as_format_1(&current, false);
    let mut tampered = f1.clone();
    map(&mut tampered).get_mut("body").map(|b| map(b).insert("state".into(), body(&with_record(&f1, "outbox", "status", "completed".into())).get("state").unwrap().clone()));
    let tampered = sealed(tampered);
    let err = OmenDomain::migrate_checkpoint(&tampered).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidSchema, "{err}");
    assert!(err.message.contains("state hash"), "{err}");
    assert_eq!(receiver.dom.restore_checkpoint(&tampered).unwrap_err().code, ErrorCode::InvalidSchema);

    // A request whose attempt or record schema is not one: refused by name, not coerced to 1. (A late format-1 body
    // carries no attempt number, so only its record schema can be malformed there.)
    for (field, value, in_format_1) in [("attempt", 0, false), ("attempt", -2, false), ("schema_version", 0, true)] {
        let cp = with_record(&current, "outbox", field, value.into());
        let err = refused(receiver.dom.restore_checkpoint(&cp));
        assert_eq!(err.code, ErrorCode::InvalidSchema, "{field} {value}: {err}");
        assert!(err.message.contains(field), "{err}");
        if in_format_1 {
            let err = refused(OmenDomain::migrate_checkpoint(&as_format_1(&cp, false)));
            assert_eq!(err.code, ErrorCode::InvalidSchema, "{field} {value}: {err}");
            assert!(err.message.contains(field), "{err}");
        }
    }
    // A checksum that does not cover the body.
    let mut broken = current.clone();
    map(&mut broken).insert("checksum".into(), "0".into());
    assert_eq!(receiver.dom.restore_checkpoint(&broken).unwrap_err().code, ErrorCode::InvalidSchema);
    assert_eq!(OmenDomain::migrate_checkpoint(&broken).unwrap_err().code, ErrorCode::InvalidSchema);
    assert_eq!(receiver.dom.state_hash(), before);
}

#[test]
fn a_pending_request_at_a_record_schema_this_engine_does_not_read_is_refused_and_a_finished_one_is_kept() {
    // The migration declares its source: asked to run on another, it refuses and leaves the source as it is.
    let run = Run::to_ask_in_flight("d");
    let current = run.dom.export_checkpoint();
    let transform = registered_checkpoint_migrations()[0].transform;
    let direct = transform(&versioned(&current, 3)).unwrap_err();
    assert_eq!(direct.code, ErrorCode::IncompatibleVersion);
    assert!(direct.message.contains("reads checkpoint format 1, not 3"), "{direct}");
    assert_eq!(json::encode(&transform(&versioned(&current, 1)).unwrap()), json::encode(&OmenDomain::migrate_checkpoint(&versioned(&current, 1)).unwrap()));

    // A pending request at record schema 2: no request migration is declared, so neither the migration nor a restore
    // takes it, and nothing changes.
    let mut receiver = Run::new(&pack(1), "d");
    let before = receiver.dom.state_hash();
    let at_two = with_record(&current, "outbox", "schema_version", 2.into());
    let text = json::encode(&at_two);
    let err = receiver.dom.restore_checkpoint(&at_two).unwrap_err();
    assert_eq!(err.code, ErrorCode::IncompatibleVersion, "{err}");
    assert!(err.message.contains("request:") && err.message.contains("record schema 2"), "{err}");
    assert_eq!(receiver.dom.state_hash(), before);
    assert_eq!(json::encode(&at_two), text);
    let f1 = as_format_1(&at_two, false);
    let err = OmenDomain::migrate_checkpoint(&f1).unwrap_err();
    assert_eq!(err.code, ErrorCode::IncompatibleVersion, "{err}");
    assert!(err.message.contains("record schema 2"), "{err}");
    let err = receiver.dom.restore_checkpoint(&f1).unwrap_err();
    assert_eq!(err.code, ErrorCode::IncompatibleVersion, "{err}");
    assert_eq!(receiver.dom.state_hash(), before);

    // The same request finished: its record is history, kept as it is.
    let mut finished = run;
    finished.to_the_end();
    let done = with_record(&finished.dom.export_checkpoint(), "outbox", "schema_version", 2.into());
    let mut receiver = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(1), &finished.w.capabilities()).unwrap();
    receiver.restore_checkpoint(&done).unwrap();
    receiver.check_invariants().unwrap();
    let at_two: Vec<&omen::ExternalRequest> = receiver.outbox.values().filter(|r| r.schema_version == 2).collect();
    assert_eq!((at_two.len(), at_two[0].status.as_str()), (1, "completed"));
    // And the migration of a format-1 body holding it ends in the same restored domain.
    let mut via_migration = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(1), &finished.w.capabilities()).unwrap();
    via_migration.restore_checkpoint(&as_format_1(&done, false)).unwrap();
    assert_eq!(via_migration.state_hash(), receiver.state_hash());
}

// ------------------------------------------------------ content schema version 1 and version 2 run the same content alike

#[test]
fn the_same_v1_compatible_content_declared_as_schema_version_1_and_as_2_runs_to_the_same_state_hashes() {
    let v1 = pack(1);
    let v2 = pack(2);
    assert_eq!((v1.schema_version, v1.is_experimental()), (1, false));
    assert_eq!((v2.schema_version, v2.is_experimental()), (2, true));
    assert_eq!(v1.manifest_hash(), v2.manifest_hash(), "the declared version is not part of the content's identity");

    // The same story told twice, with a suspended obligation and instance and a save and restore, and the state hash
    // after every step.
    let tell = |schema: u8| -> (Run, Vec<String>, Value) {
        let mut run = Run::new(&pack(schema), "d");
        let mut hashes = vec![run.dom.state_hash()];
        let inst = run.inst.clone();
        run.input("cmd:hold", "core:suspend_obligation", Value::map([("instance_id", inst.as_str().into()), ("obligation_def_id", "t:debt".into())]));
        hashes.push(run.dom.state_hash());
        run.w.set_fact("go:ask", true.into());
        run.epoch();
        run.epoch();
        hashes.push(run.dom.state_hash());
        run.input("cmd:release", "core:resume_obligation", Value::map([("instance_id", inst.as_str().into()), ("obligation_def_id", "t:debt".into())]));
        run.input("cmd:pause", "core:suspend_instance", Value::map([("instance_id", inst.as_str().into())]));
        hashes.push(run.dom.state_hash());
        run.epoch();
        hashes.push(run.dom.state_hash());
        run.input("cmd:go", "core:resume_instance", Value::map([("instance_id", inst.as_str().into())]));
        hashes.push(run.dom.state_hash());
        let saved = run.dom.export_checkpoint();
        let mut back = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack(schema), &run.w.capabilities()).unwrap();
        back.restore_checkpoint(&saved).unwrap();
        assert_eq!(back.state_hash(), *hashes.last().unwrap());
        run.to_the_end();
        hashes.push(run.dom.state_hash());
        let obs = Observer::unrestricted("test");
        let history = Value::List(run.dom.read_history(0, 1000, &obs).unwrap().iter().map(|e| e.to_value()).collect());
        (run, hashes, history)
    };
    let (run1, hashes1, history1) = tell(1);
    let (run2, hashes2, history2) = tell(2);
    assert_eq!(hashes1.len(), 7);
    assert_eq!(hashes1, hashes2, "the same content under either declared version is the same run");
    assert_eq!(history1, history2, "and leaves the same journal");
    assert_eq!(json::encode(&run1.dom.export_checkpoint()), json::encode(&run2.dom.export_checkpoint()));
    assert_eq!(run1.dom.instances, run2.dom.instances);
    assert_eq!(run1.dom.instances[&run1.inst].status, InstanceStatus::Resolved);
}
