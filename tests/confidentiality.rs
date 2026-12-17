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
    let open_trace = dom.explain_selection_as(&open, &player).expect("open occurrence trace readable");
    let open_trace_text = json::encode(&open_trace.to_value());
    assert_eq!(leaks(&open_trace_text), Vec::<&str>::new(), "explain_selection_as leaked secret peer: {open_trace_text}");
    let gm_open_trace = dom.explain_selection_as(&open, &gm).expect("gm sees open trace");
    assert!(json::encode(&gm_open_trace.to_value()).contains("t:betrayal"), "gm should see secret peer in ranking");
}

#[test]
fn om_r03_t3_all_six_surfaces_filter_and_redact_restricted_facts() {
    use nexus::NarrativeRunner;
    // A minimal nexus::Provider over ReferenceNarrativeWorld to drive NarrativeRunner::run_epoch.
    struct WorldProv {
        w: ReferenceNarrativeWorld,
    }
    impl nexus::Provider for WorldProv {
        fn describe(&self) -> nexus::ServiceDescriptor {
            let mut d = nexus::ServiceDescriptor::new("w", "test", "1");
            d.capabilities = self.w.capabilities();
            d
        }
        fn get_frontier(&self, _scope: &str) -> nexus::Result<nexus::Frontier> {
            Ok(nexus::Frontier { revision: nexus::Revision(format!("r{}", self.w.revision())), cursor: self.w.cursor(), tick: self.w.tick() })
        }
        fn query_at(&self, _frontier: Option<&nexus::Frontier>, query: &Value, _observer: &Observer) -> nexus::Result<nexus::provider::ProjectionPage> {
            let items = match nexus::SharedQuery::try_from_value(query)? {
                Some(nexus::SharedQuery::EntitiesOfType { entity_type }) => {
                    self.w.entities_of_type(&entity_type).into_iter().map(|id| Value::map([("id", id.into())])).collect()
                }
                Some(nexus::SharedQuery::EntityAvailable { entity_id }) => {
                    self.w.entity_available(&entity_id).map(|a| Value::map([("available", a.into())])).into_iter().collect()
                }
                Some(nexus::SharedQuery::WorldFact { predicate, .. }) => {
                    self.w.fact(&predicate).map(|v| Value::map([("value", v)])).into_iter().collect()
                }
                _ => Vec::new(),
            };
            Ok(nexus::provider::ProjectionPage { frontier: self.get_frontier("world")?, items })
        }
        fn read_events(&self, _scope: &str, after: Cursor, through: Option<Cursor>, _filter: &EventFilter, _observer: &Observer, limit: usize) -> nexus::Result<nexus::provider::EventPage> {
            let mut evs: Vec<nexus::Event> = self.w.events_since(after).into_iter().filter(|e| through.map_or(true, |t| e.sequence <= t)).collect();
            evs.truncate(limit);
            let next_cursor = evs.last().map_or(after, |e| e.sequence);
            Ok(nexus::provider::EventPage { events: evs.into_iter().map(Into::into).collect(), next_cursor, frontier: self.get_frontier("world")? })
        }
        fn submit(&mut self, _intent: &nexus::Intent) -> nexus::Result<nexus::Receipt> {
            Err(nexus::NexusError::new(ErrorCode::Unsupported, "read-only"))
        }
        fn status(&self, _op: &str) -> nexus::Result<nexus::Receipt> {
            Err(nexus::NexusError::new(ErrorCode::UnknownReference, "none"))
        }
    }

    const RICH_PACK: &str = r#"{
        "pack_id": "t:rich",
        "schema_version": 2,
        "graphs": {
            "t:mixed": {
                "roles": [
                    {"id": "t:host", "entity_type": "person", "mode": "context", "context_key": "public_host"},
                    {"id": "t:traitor", "entity_type": "spy", "mode": "context", "context_key": "secret_agent",
                     "hold": {"refuses": ["core:move"], "reason": "secret plot"}}
                ],
                "nodes": [
                    {"id": "t:dinner", "roles": ["t:host"], "priority": 10,
                     "outcomes": [{"id": "served", "when": {"op": "lit", "value": "true"},
                                   "effects": [{"type": "establish_assertion", "proposition": "t:dinner_was_served"}]}]},
                    {"id": "t:betrayal", "visibility_policy": "gm", "roles": ["t:traitor"], "kind": "world_action",
                     "exclusion_keys": ["t:shared_key"], "priority": 20,
                     "start_effects": [{"type": "request_world_action", "action": "t:poison", "parameters": {"dish": "t:soup"}}],
                     "outcomes": [{"id": "poisoned", "when": {"op": "request_result_is", "value": "completed"},
                                   "effects": [{"type": "establish_assertion", "proposition": "t:the_soup_is_poisoned"}]}]},
                    {"id": "t:gm_deferred", "visibility_policy": "gm", "roles": ["t:traitor"],
                     "eligibility": {"op": "fact_equals", "key": "t:never_true", "value": true}},
                    {"id": "t:after_secret", "roles": ["t:host"], "exclusion_keys": ["t:shared_key"],
                     "eligibility": {"op": "all", "args": [
                         {"op": "outcome_is", "node": "t:betrayal", "outcome": "poisoned"},
                         {"op": "obligation_is", "obligation": "t:hide_the_vial", "status": "open"}
                     ]}},
                    {"id": "t:public_blocked", "roles": ["t:host"], "exclusion_keys": ["t:shared_key"], "priority": 1,
                     "eligibility": {"op": "lit", "value": "true"},
                     "repeat": {"scope": "instance", "max_count": 2, "cooldown_ticks": 0}}
                ],
                "obligations": [{"id": "t:hide_the_vial", "open_on": "t:betrayal", "permitted_dispositions": ["hidden"]}],
                "completion_condition": {"op": "lit", "value": "false"}
            },
            "t:secret_only": {
                "roles": [{"id": "t:mastermind", "entity_type": "spy", "mode": "context", "context_key": "boss"}],
                "nodes": [
                    {"id": "t:cabal_plan", "visibility_policy": "gm", "roles": ["t:mastermind"],
                     "outcomes": [{"id": "plotted", "when": {"op": "lit", "value": "true"}}]}
                ],
                "activation_triggers": [
                    {"id": "t:cabal_trig", "event_type": "t:whisper", "context_map": {"boss": "$actor"}}
                ],
                "completion_condition": {"op": "lit", "value": "false"}
            }
        }
    }"#;

    let pack = load::content_pack(&json::parse(RICH_PACK).unwrap()).unwrap();
    let mut wp = WorldProv { w: ReferenceNarrativeWorld::new("w") };
    wp.w.add_entity("p:ann", "person", true);
    wp.w.add_entity("spy:eve", "spy", true);
    wp.w.add_entity("spy:mallory", "spy", true);
    wp.w.emit_event_with("t:whisper", Some("spy:eve"), vec![], Value::map([]));
    let mut dom = OmenDomain::create_domain(DomainConfig::new("d", "w", 1), pack, &wp.w.capabilities()).unwrap();
    let mixed = dom
        .instantiate_graph(
            "t:mixed",
            BTreeMap::from([("public_host".into(), "p:ann".into()), ("secret_agent".into(), "spy:eve".into())]),
            "cmd:mixed",
        )
        .unwrap();
    // Bind secret role before any occurrence runs to test observer_view leakage of pre-occurrence bindings.
    dom.submit_input(
        "cmd:bind_secret",
        "core:replace_binding",
        None,
        Value::map([
            ("instance_id", mixed.as_str().into()),
            ("role_id", "t:traitor".into()),
            ("entity_id", "spy:eve".into()),
            ("cause", "setup".into()),
        ]),
    )
    .unwrap();

    let player = Observer::scoped("player", &[]);
    let gm = Observer::scoped("gm", &["gm"]);

    // Run through NarrativeRunner::run_epoch with player observer (Path 2).
    let epoch_val = NarrativeRunner::run_epoch(&mut dom, &wp, &player, 10).unwrap();
    let epoch_text = json::encode(&epoch_val);

    // Complete hold request and replace secret binding to emit RoleHoldRequested, HoldResult, RoleHoldReleased (Path 5).
    let hold_reqs: Vec<String> = dom.read_pending_requests(Some("world")).iter().filter(|r| r.action_type == "core:place_hold").map(|r| r.request_id.clone()).collect();
    assert!(!hold_reqs.is_empty(), "secret traitor role should have placed a hold");
    for (idx, hreq) in hold_reqs.iter().enumerate() {
        dom.submit_input(&format!("cmd:hold:{idx}"), "core:record_task_result", None, Value::map([("request_id", hreq.as_str().into()), ("status", "completed".into())])).unwrap();
    }
    dom.submit_input(
        "cmd:rebind_secret",
        "core:replace_binding",
        None,
        Value::map([
            ("instance_id", mixed.as_str().into()),
            ("role_id", "t:traitor".into()),
            ("entity_id", "spy:mallory".into()),
            ("cause", "swap".into()),
        ]),
    )
    .unwrap();

    let all_secrets = [
        "t:betrayal",
        "t:gm_deferred",
        "t:traitor",
        "t:poison",
        "t:the_soup_is_poisoned",
        "t:hide_the_vial",
        "spy:eve",
        "spy:mallory",
        "secret_agent",
        "t:secret_only",
        "t:cabal_plan",
        "t:cabal_trig",
        "t:mastermind",
    ];
    let check_no_leaks = |surface: &str, text: &str| {
        let found: Vec<&str> = all_secrets.iter().copied().filter(|s| text.contains(s)).collect();
        assert!(found.is_empty(), "{surface} leaked secrets {found:?} in: {text}");
    };

    // Path 2: NarrativeRunner::run_epoch deferred must filter restricted nodes.
    check_no_leaks("NarrativeRunner::run_epoch", &epoch_text);

    // Path 1: explain_selection_as on public occurrence must filter ranking & deferred_reasons.
    let dinner_occ = dom.instances[&mixed].occurrences.values().find(|o| o.node_id == "t:dinner").unwrap().occurrence_id.clone();
    let sel = dom.explain_selection_as(&dinner_occ, &player).expect("public selection readable");
    check_no_leaks("explain_selection_as(player)", &json::encode(&sel.to_value()));

    // Path 3: observer_view / query_at must hide secret context keys, secret roles, and hidden-only instances.
    let view_text = json::encode(&Value::List(dom.query_at(None, &Value::map([]), &player).unwrap().items));
    check_no_leaks("query_at/observer_view(player)", &view_text);
    assert!(view_text.contains("p:ann"), "public host stays visible");
    // Hidden-only instance id must not appear in player view.
    let secret_inst = dom.instances.values().find(|i| i.graph_id == "t:secret_only").unwrap().instance_id.clone();
    assert!(!view_text.contains(&secret_inst), "hidden-only instance id leaked: {view_text}");
    let gm_view = json::encode(&Value::List(dom.query_at(None, &Value::map([]), &gm).unwrap().items));
    assert!(gm_view.contains(&secret_inst) && gm_view.contains("spy:eve"), "gm sees restricted state");

    // Path 4: explain_candidate_as must redact policy name on NotAuthorised, secret exclusion_owners, and hidden-node leaf traces.
    let err = dom.explain_candidate_as(&mixed, "t:betrayal", &wp.w, &player).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotAuthorised);
    assert!(!err.message.contains("gm") && !err.message.contains("t:betrayal"), "NotAuthorised leaked policy/node: {}", err.message);

    let after_ex = dom.explain_candidate_as(&mixed, "t:after_secret", &wp.w, &player).unwrap();
    let after_leaves = format!("{:?}", after_ex.eval.leaves);
    check_no_leaks("explain_candidate_as leaves(player)", &after_leaves);
    let gm_after = dom.explain_candidate_as(&mixed, "t:after_secret", &wp.w, &gm).unwrap();
    assert!(format!("{:?}", gm_after.eval.leaves).contains("t:betrayal"), "gm sees unredacted leaves");

    let blocked_ex = dom.explain_candidate_as(&mixed, "t:public_blocked", &wp.w, &player).unwrap();
    let betrayal_occ = dom.instances[&mixed].occurrences.values().find(|o| o.node_id == "t:betrayal").unwrap().occurrence_id.clone();
    assert_eq!(blocked_ex.exclusion_owners, vec![("t:shared_key".into(), "<redacted>".into())], "secret exclusion owner must be redacted");
    let owners_text = format!("{:?}", blocked_ex.exclusion_owners);
    assert!(!owners_text.contains(&betrayal_occ), "secret exclusion owner leaked: {owners_text}");
    let gm_epoch_val = NarrativeRunner::run_epoch(&mut dom, &wp, &gm, 10).unwrap();
    assert!(json::encode(&gm_epoch_val).contains("t:gm_deferred"), "gm run_epoch sees restricted deferred node");
    let gm_blocked = dom.explain_candidate_as(&mixed, "t:public_blocked", &wp.w, &gm).unwrap();
    assert!(format!("{:?}", gm_blocked.exclusion_owners).contains(&betrayal_occ), "gm sees exclusion owner");

    // Path 5: read_history and read_events must not leak secret role holds (requested, result, released) or hidden-only GraphInstantiated.
    let hist_player = dom.read_history(0, 1000, &player).unwrap();
    let hist_text = json::encode(&Value::List(hist_player.iter().map(|e| e.to_value()).collect()));
    check_no_leaks("read_history(player)", &hist_text);
    assert!(!hist_text.contains(&secret_inst), "hidden-only instance leaked in journal: {hist_text}");
    let ev_player = dom.read_events(nexus::journal::NARRATIVE, 0 as Cursor, None, &EventFilter::default(), &player, 1000).unwrap();
    let ev_text = json::encode(&Value::List(ev_player.events.iter().map(|e| e.to_value()).collect()));
    check_no_leaks("read_events(player)", &ev_text);
    let hist_gm = dom.read_history(0, 1000, &gm).unwrap();
    assert!(hist_gm.iter().any(|e| e.event_type == "role.hold_requested"));
    assert!(hist_gm.iter().any(|e| e.event_type == "role.hold_released"));
    assert!(hist_gm.iter().any(|e| e.event_type == "hold.result"));

    // Path 6: activation_trace_as / explain_activation_as must hide secret-only graph activations.
    let act_player = dom.activation_trace_as(&player);
    let act_text = json::encode(&Value::List(act_player.iter().map(|d| d.to_value()).collect()));
    check_no_leaks("activation_trace_as(player)", &act_text);
    assert!(dom.explain_activation_as("t:secret_only", &player).is_empty());
    assert!(!dom.explain_activation_as("t:secret_only", &gm).is_empty());
}
