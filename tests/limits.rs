//! Retention and operational limits (OM-R03.T4; spec 28: "Define configurable limits for nodes per graph, concurrent
//! instances, active occurrences, predicate depth, binding combinations, requests per epoch, causal depth, retained
//! trace size, event page size, and total work per epoch. Return a diagnostic and a continuation token when a runtime
//! limit is reached. Reject definitions that exceed static limits."; spec 23: "Record truncation when a diagnostic budget
//! limits alternatives. Keep sufficient committed inputs, configuration, and random state to reproduce decisions even
//! when optional detailed traces are compacted"; spec 27.1; BA-CAR-002 OM-R03.T4: "Retention respects approved limits and
//! preserves required causal references; expired detail is reported rather than fabricated").

use nexus::{json, Cursor, ErrorCode, EventFilter, Observer, Provider, Value};
use omen::provider::{ReferenceNarrativeWorld, WorldView};
use omen::{load, DomainConfig, OmenDomain};
use omen::RetentionLimits;
use std::collections::BTreeMap;

/// A node that is selected as soon as an event it waits for is seen, so a tick can select many occurrences.
fn pack(node_count: usize) -> omen::ContentPack {
    let nodes: Vec<String> = (0..node_count)
        .map(|i| {
            format!(
                r#"{{"id": "t:n{i}", "kind": "narrative", "eligibility": {{"op": "event_occurred", "event_type": "t:go"}},
                    "outcomes": [{{"id": "ok", "when": {{"op": "lit", "value": "true"}},
                        "effects": [{{"type": "establish_assertion", "proposition": "t:a{i}"}}]}}]}}"#
            )
        })
        .collect();
    let text = format!(
        r#"{{"pack_id": "t:limits", "graphs": {{"t:g": {{"nodes": [{}], "completion_condition": {{"op": "lit", "value": "false"}}}}}}}}"#,
        nodes.join(",")
    );
    load::content_pack(&json::parse(&text).unwrap()).unwrap()
}

fn world_with_event() -> ReferenceNarrativeWorld {
    let mut w = ReferenceNarrativeWorld::new("w");
    w.emit_event("t:go", Value::map([]));
    w
}

// ---------------------------------------------------------------------------------------------- static limits

#[test]
fn om_r03_t4_static_limits_reject_definitions_that_exceed_them_with_a_diagnostic() {
    // nodes per graph
    let cfg = DomainConfig::new("d", "w", 1);
    let limits = RetentionLimits { max_nodes_per_graph: 3, ..RetentionLimits::default() };
    let report = OmenDomain::validate_content_with_limits(&pack(4), &cfg.validation, &limits);
    assert!(!report.valid);
    assert!(
        report.diagnostics.iter().any(|d| d.severity == "error" && d.code == "LIMIT_EXCEEDED" && d.message.contains("nodes per graph")),
        "{:?}",
        report.diagnostics
    );
    let ok = OmenDomain::validate_content_with_limits(&pack(3), &cfg.validation, &limits);
    assert!(ok.valid, "at the limit is allowed: {:?}", ok.diagnostics);

    // predicate depth
    let deep = r#"{"pack_id": "t:deep", "graphs": {"t:g": {"nodes": [{"id": "t:n", "kind": "narrative",
        "eligibility": {"op": "not", "arg": {"op": "not", "arg": {"op": "not", "arg": {"op": "lit", "value": "true"}}}},
        "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}],
        "completion_condition": {"op": "lit", "value": "false"}}}}"#;
    let deep_pack = load::content_pack(&json::parse(deep).unwrap()).unwrap();
    let limits = RetentionLimits { max_predicate_depth: 2, ..RetentionLimits::default() };
    let report = OmenDomain::validate_content_with_limits(&deep_pack, &cfg.validation, &limits);
    assert!(report.diagnostics.iter().any(|d| d.code == "LIMIT_EXCEEDED" && d.message.contains("predicate depth")), "{:?}", report.diagnostics);
    let shallow = RetentionLimits { max_predicate_depth: 4, ..RetentionLimits::default() };
    assert!(OmenDomain::validate_content_with_limits(&deep_pack, &cfg.validation, &shallow).valid);

    // causal depth (chain n0 -> n1 -> n2 has depth 2)
    let chain = r#"{"pack_id": "t:chain", "graphs": {"t:g": {"nodes": [{"id": "t:n0"}, {"id": "t:n1"}, {"id": "t:n2"}],
        "edges": [{"id": "t:e1", "kind": "requires", "source": "t:n0", "target": "t:n1"},
                  {"id": "t:e2", "kind": "requires", "source": "t:n1", "target": "t:n2"}],
        "completion_condition": {"op": "lit", "value": "false"}}}}"#;
    let chain_pack = load::content_pack(&json::parse(chain).unwrap()).unwrap();
    let cd_lim = RetentionLimits { max_causal_depth: 1, ..RetentionLimits::default() };
    let rep = OmenDomain::validate_content_with_limits(&chain_pack, &cfg.validation, &cd_lim);
    assert!(rep.diagnostics.iter().any(|d| d.code == "LIMIT_EXCEEDED" && d.message.contains("causal depth")), "{:?}", rep.diagnostics);
    assert!(OmenDomain::validate_content_with_limits(&chain_pack, &cfg.validation, &RetentionLimits { max_causal_depth: 2, ..RetentionLimits::default() }).valid);

    // create_domain refuses content over the configured static limits
    let mut strict = DomainConfig::new("d", "w", 1);
    strict.limits.max_nodes_per_graph = 2;
    let err = OmenDomain::create_domain(strict, pack(3), &world_with_event().capabilities).err().expect("over the static limit is refused");
    assert_eq!(err.code, ErrorCode::InvalidSchema);
    assert!(err.message.contains("nodes per graph"), "{}", err.message);
}

// ---------------------------------------------------------------------------------------------- runtime limits

#[test]
fn om_r03_t4_runtime_limits_return_a_diagnostic_and_a_continuation_token() {
    // concurrent instances
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.limits.max_concurrent_instances = 2;
    let w = world_with_event();
    let mut dom = OmenDomain::create_domain(cfg, pack(1), &w.capabilities).unwrap();
    dom.instantiate_graph("t:g", BTreeMap::new(), "i:1").unwrap();
    dom.instantiate_graph("t:g", BTreeMap::new(), "i:2").unwrap();
    let err = dom.instantiate_graph("t:g", BTreeMap::new(), "i:3").unwrap_err();
    assert_eq!(err.code, ErrorCode::WorkLimitReached, "{}", err.message);
    assert!(err.message.contains("concurrent instances"), "{}", err.message);
    assert_eq!(dom.instances.len(), 2, "a refused start changes nothing");

    // requests per epoch: a diagnostic is journaled and work is preserved for a later epoch
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.limits.max_requests_per_epoch = 1;
    let ask = r#"{"pack_id": "t:req", "graphs": {"t:g": {"nodes": [
        {"id": "t:ask", "kind": "world_action", "start_effects": [{"type": "request_world_action", "action": "t:a"}],
         "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]},
        {"id": "t:ask2", "kind": "world_action", "start_effects": [{"type": "request_world_action", "action": "t:b"}],
         "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]}],
        "completion_condition": {"op": "lit", "value": "false"}}}}"#;
    let p = load::content_pack(&json::parse(ask).unwrap()).unwrap();
    let w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(cfg, p, &w.capabilities).unwrap();
    dom.instantiate_graph("t:g", BTreeMap::new(), "i:1").unwrap();
    let r = dom.process_epoch(&w, 64).unwrap();
    assert!(r.work_limit_reached, "the request limit leaves work: {:?}", r);
    assert!(r.continuation.is_some(), "with a continuation token");
    assert_eq!(dom.read_pending_requests(None).len(), 1, "only the limit's worth of requests was made");
    assert!(
        dom.journal.iter().any(|e| e.event_type == "diagnostic.limit_reached" && e.payload.get("limit").and_then(Value::as_str) == Some("max_requests_per_epoch")),
        "the diagnostic names the limit"
    );
    dom.check_invariants().unwrap();

    // active occurrences: a further selection is left with WORK_LIMIT_REACHED and a continuation token
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.limits.max_active_occurrences = 1;
    let w = world_with_event();
    let hold = r#"{"pack_id": "t:hold", "graphs": {"t:g": {"nodes": [
        {"id": "t:ask", "kind": "world_action", "start_effects": [{"type": "request_world_action", "action": "t:a"}],
         "outcomes": [{"id": "ok", "when": {"op": "request_result_is", "value": "completed"}}]}],
        "completion_condition": {"op": "lit", "value": "false"}}}}"#;
    let p = load::content_pack(&json::parse(hold).unwrap()).unwrap();
    let mut dom = OmenDomain::create_domain(cfg, p, &w.capabilities).unwrap();
    dom.instantiate_graph("t:g", BTreeMap::new(), "i:1").unwrap();
    dom.instantiate_graph("t:g", BTreeMap::new(), "i:2").unwrap();
    let r = dom.process_epoch(&w, 64).unwrap();
    assert_eq!(r.occurrences_selected, 1);
    assert!(r.work_limit_reached && r.continuation.is_some());
    assert!(r.deferred.iter().any(|(_, _, why)| why == "WORK_LIMIT_REACHED"), "{:?}", r.deferred);
    dom.check_invariants().unwrap();
}

// ---------------------------------------------------------------------------------------------- retention

#[test]
fn om_r03_t4_retained_trace_size_is_bounded_and_expired_detail_is_reported_not_fabricated() {
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.limits.max_selection_traces = 2;
    let w = world_with_event();
    let mut dom = OmenDomain::create_domain(cfg, pack(1), &w.capabilities).unwrap();
    for i in 0..4 {
        dom.instantiate_graph("t:g", BTreeMap::new(), &format!("i:{i}")).unwrap();
    }
    dom.process_epoch(&w, 64).unwrap();
    // Four selections happened, at most two traces are kept, and what was dropped is reported.
    let selected = dom.journal.iter().filter(|e| e.event_type == "node.selected").count();
    assert_eq!(selected, 4);
    assert!(dom.retained_selection_trace_count() <= 2, "{}", dom.retained_selection_trace_count());
    let expired = dom.expired_detail_report();
    let traces_expired: i64 = expired.get("selection_traces_expired").and_then(Value::as_int).unwrap_or(0);
    assert_eq!(traces_expired, 2, "{:?}", expired);
    // An expired trace is reported as expired, never fabricated.
    let kept: Vec<String> = dom.retained_selection_trace_ids();
    assert_eq!(kept.len(), 2);
    let some_dropped = dom
        .journal
        .iter()
        .filter(|e| e.event_type == "node.selected")
        .map(|e| e.occurrence_id.clone().unwrap())
        .find(|o| !kept.contains(o))
        .unwrap();
    let r = dom.explain_selection_reported(&some_dropped);
    assert!(matches!(&r, Err(e) if e.code == ErrorCode::StaleCursor && e.message.contains("expired")), "{r:?}");
    // A trace still retained reads as before.
    dom.explain_selection_reported(&kept[0]).unwrap();
    // The journal (the committed causal record) is whole: the trace is the diagnostic that compacts.
    assert_eq!(dom.journal.iter().filter(|e| e.event_type == "node.selected").count(), 4);
    dom.check_invariants().unwrap();

    // The limits are in the checkpoint: a restore keeps the same retained traces.
    let cp = dom.export_checkpoint();
    let mut back = OmenDomain::create_domain(dom.cfg.clone(), pack(1), &w.capabilities).unwrap();
    back.restore_checkpoint(&cp).unwrap();
    assert_eq!(back.retained_selection_trace_ids(), dom.retained_selection_trace_ids());
}

#[test]
fn om_r03_t4_journal_and_activation_trace_retention_preserve_required_causal_references() {
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.limits.max_journal_events = 12;
    let w = world_with_event();
    let mut dom = OmenDomain::create_domain(cfg, pack(2), &w.capabilities).unwrap();
    for i in 0..6 {
        dom.instantiate_graph("t:g", BTreeMap::new(), &format!("i:{i}")).unwrap();
    }
    dom.process_epoch(&w, 64).unwrap();
    assert!(dom.journal.len() <= 12, "{}", dom.journal.len());
    // Compacted records keep their causal references: the retained tail's causes resolve to retained events or to
    // the compacted summary, never to a dangling id.
    let report = dom.expired_detail_report();
    let journal_expired: i64 = report.get("journal_events_compacted").and_then(Value::as_int).unwrap_or(0);
    assert!(journal_expired > 0, "{:?}", report);
    dom.check_invariants().unwrap();
    // The state hash is stable across the compaction boundary: the summary is part of the state.
    let h1 = dom.state_hash();
    let cp = dom.export_checkpoint();
    let mut back = OmenDomain::create_domain(dom.cfg.clone(), pack(2), &w.capabilities).unwrap();
    back.restore_checkpoint(&cp).unwrap();
    assert_eq!(back.state_hash(), h1);
    assert_eq!(back.journal.len(), dom.journal.len());
    // And an unrestricted reader is told what was compacted, in place of the dropped events.
    let page = Provider::read_events(&dom, nexus::journal::NARRATIVE, 0 as Cursor, None, &EventFilter::default(), &Observer::unrestricted("host"), 1000).unwrap();
    assert!(page.events.iter().any(|e| e.event_type == "diagnostic.journal_compacted"), "the compaction is recorded where the events were");
}

#[test]
fn om_r03_t4_consumed_event_records_compact_while_the_consumption_scope_and_causes_are_kept() {
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.limits.max_consumed_event_records = 1;
    let consume = r#"{"pack_id": "t:cons", "graphs": {"t:g": {"nodes": [{"id": "t:tally", "kind": "narrative",
        "eligibility": {"op": "event_matched", "event_type": "t:ping", "scope": "instance", "consume": "t:tally"},
        "repeat": {"scope": "instance", "max_count": 10},
        "outcomes": [{"id": "ok", "when": {"op": "lit", "value": "true"}}]}],
        "completion_condition": {"op": "lit", "value": "false"}}}}"#;
    let p = load::content_pack(&json::parse(consume).unwrap()).unwrap();
    let mut w = ReferenceNarrativeWorld::new("w");
    let mut dom = OmenDomain::create_domain(cfg, p, &w.capabilities).unwrap();
    let inst = dom.instantiate_graph("t:g", BTreeMap::new(), "i:1").unwrap();
    for _ in 0..4 {
        w.emit_event_with("t:ping", None, vec!["instance:1".into()], Value::map([]));
    }
    let r = dom.process_epoch(&w, 64).unwrap();
    assert_eq!(r.occurrences_selected, 4, "each ping is taken once");
    let i = &dom.instances[&inst];
    // Every event id stays recorded under its consumption scope (spec 9.3): the ids are the causal references.
    assert_eq!(i.consumed_events.get("t:tally").map(|s| s.len()), Some(4));
    // But the full records of taken events are compacted to the limit; what was dropped is reported.
    let taken_records = i.matched_events.iter().filter(|m| i.consumed_events.get("t:tally").map_or(false, |s| s.contains(&m.event_id))).count();
    assert!(taken_records <= 1, "{}", taken_records);
    let report = dom.expired_detail_report();
    assert!(report.get("consumed_event_records_expired").and_then(Value::as_int).unwrap_or(0) >= 3, "{:?}", report);
    dom.check_invariants().unwrap();
    // The occurrences the events caused are kept, each citing its event.
    assert!(dom.journal.iter().filter(|e| e.event_type == "node.selected").all(|e| !e.cause_event_refs.is_empty()));
}

#[test]
fn om_r03_t4_event_page_size_is_configurable_through_provider_view() {
    use omen::nexus_world::ProviderView;
    struct PageWorld(ReferenceNarrativeWorld);
    impl Provider for PageWorld {
        fn describe(&self) -> nexus::ServiceDescriptor {
            let mut d = nexus::ServiceDescriptor::new("w", "ref", "1");
            d.capabilities = self.0.capabilities();
            d
        }
        fn get_frontier(&self, _scope: &str) -> nexus::Result<nexus::Frontier> {
            Ok(nexus::Frontier { revision: nexus::Revision(format!("r{}", self.0.revision())), cursor: self.0.cursor(), tick: self.0.tick() })
        }
        fn query_at(&self, _f: Option<&nexus::Frontier>, _q: &Value, _o: &Observer) -> nexus::Result<nexus::provider::ProjectionPage> {
            Ok(nexus::provider::ProjectionPage { frontier: self.get_frontier("world")?, items: vec![] })
        }
        fn read_events(&self, _scope: &str, after: Cursor, through: Option<Cursor>, _f: &EventFilter, _o: &Observer, limit: usize) -> nexus::Result<nexus::provider::EventPage> {
            let mut evs: Vec<nexus::Event> = self.0.events_since(after).into_iter().filter(|e| through.map_or(true, |t| e.sequence <= t)).collect();
            evs.truncate(limit);
            let next_cursor = evs.last().map_or(after, |e| e.sequence);
            Ok(nexus::provider::EventPage { events: evs.into_iter().map(Into::into).collect(), next_cursor, frontier: self.get_frontier("world")? })
        }
        fn submit(&mut self, _i: &nexus::Intent) -> nexus::Result<nexus::Receipt> {
            Err(nexus::NexusError::new(ErrorCode::Unsupported, "read-only"))
        }
        fn status(&self, _id: &str) -> nexus::Result<nexus::Receipt> {
            Err(nexus::NexusError::new(ErrorCode::UnknownReference, "none"))
        }
    }
    let mut cfg = DomainConfig::new("d", "w", 1);
    cfg.limits.event_page_size = 3;
    let mut w = ReferenceNarrativeWorld::new("w");
    for i in 0..7 {
        w.emit_event(&format!("t:e{i}"), Value::map([]));
    }
    let caps = w.capabilities();
    let pw = PageWorld(w);
    let mut dom = OmenDomain::create_domain(cfg, pack(0), &caps).unwrap();
    // The page size the domain is configured with is what ProviderView asks the world for.
    assert_eq!(dom.event_page_size(), 3);
    let view = ProviderView::with_page_size(&pw, Observer::unrestricted("omen"), dom.event_page_size());
    let (page, next) = view.events_page_since(0).unwrap();
    assert_eq!(page.len(), 3, "a page is the configured size");
    let (page2, _) = view.events_page_since(next).unwrap();
    assert_eq!(page2.len(), 3);
    // A whole epoch reads the journal to its end through pages of the configured size.
    let r = dom.process_epoch(&view, 64).unwrap();
    assert_eq!(r.events_processed, 7);
}
