//! Loading OMEN content from declarative data: a graph document (the authoring tool's JSON form) into a `GraphDef`,
//! and a whole content pack, so a host can run graphs without the authoring tool (spec 6, S-02, S-09, S-11).

use crate::logic::{CondExpr, EventScope, TriBool};
use crate::schema::{
    BindingScope, ConstraintDef, ContentPack, ControlPolicy, EdgeDef, EdgeKind, EscalationStep, GraphDef, GraphTrigger,
    FailurePolicy, InvalidationRule, LateResultPolicy, NarrativeEffect, NodeDef, NodeKind, ObligationDef, OutcomeDef, OutcomeGroupDef, RepeatPolicy, RepeatScope,
    RoleDef, RoleMode,
};
use crate::state::{ObligationStatus, OccurrenceStatus};
use nexus::{ErrorCode, NexusError, Result, Value};
use std::collections::BTreeMap;

/// The version of the content schema this loader reads (spec 7: "A content manifest shall declare pack ID, version,
/// schema version"). Version 1 is the graph document of SPECIFICATION.md 1.0. Version 2 adds what
/// `omen_addendum_01.md` adds: a graph's `activation_triggers`, and an obligation's `deadline_disposition` and
/// `priority`.
pub const CONTENT_SCHEMA_VERSION: i64 = 2;

/// The parts schema version 2 adds to a graph document that `graph` uses, each named.
fn version_2_parts(graph: &Value) -> Vec<String> {
    let mut used = Vec::new();
    if graph.get("activation_triggers").and_then(Value::as_list).map_or(false, |l| !l.is_empty()) {
        used.push("activation_triggers".to_string());
    }
    for o in graph.get("obligations").and_then(Value::as_list).into_iter().flatten() {
        for key in ["deadline_disposition", "priority"] {
            if o.get(key).map_or(false, |x| *x != Value::Null) {
                used.push(format!("obligation {}'s {key}", o.get("id").and_then(Value::as_str).unwrap_or("?")));
            }
        }
    }
    used
}

/// A content pack from data: `{pack_id, version, schema_version, required_capabilities: [..], graphs: {graph_id: graph
/// document}}`. The inverse of what an authoring tool writes; graphs are parsed with `parse_graph_def`.
/// `schema_version` is [`CONTENT_SCHEMA_VERSION`] when the pack declares none. A version this loader does not know,
/// or version 1 with a part version 2 adds, is refused as `INCOMPATIBLE_VERSION`.
pub fn content_pack(v: &Value) -> Result<ContentPack> {
    let bad = |m: &str| NexusError::new(ErrorCode::InvalidSchema, format!("content pack: {m}"));
    let schema_version = match v.get("schema_version") {
        None | Some(Value::Null) => CONTENT_SCHEMA_VERSION,
        Some(Value::Int(n)) if (1..=CONTENT_SCHEMA_VERSION).contains(n) => *n,
        Some(Value::Int(n)) => return Err(NexusError::new(ErrorCode::IncompatibleVersion, format!("content pack: schema version {n}; this loader reads 1 to {CONTENT_SCHEMA_VERSION}"))),
        Some(_) => return Err(bad("schema_version must be an integer")),
    };
    if schema_version < 2 {
        for (gid, def) in v.get("graphs").and_then(Value::as_map).into_iter().flatten() {
            if let Some(part) = version_2_parts(def).first() {
                return Err(NexusError::new(ErrorCode::IncompatibleVersion, format!("content pack: graph {gid} uses {part}, which schema version 2 adds; the pack declares version {schema_version}")));
            }
        }
    }
    let pack_id = v.get("pack_id").and_then(Value::as_str).ok_or_else(|| bad("pack_id"))?;
    let version = v.get("version").and_then(Value::as_str).unwrap_or("1");
    let mut pack = ContentPack::new(pack_id, version);
    pack.required_capabilities = v
        .get("required_capabilities")
        .and_then(Value::as_list)
        .map(|l| l.iter().filter_map(|c| c.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    for (gid, def) in v.get("graphs").and_then(Value::as_map).into_iter().flatten() {
        pack.add_graph(parse_graph_def(gid, def)?);
    }
    Ok(pack)
}

/// A content pack from data, as `content_pack` loads it, refused when it uses a shared name that `vocabulary` does
/// not define (NEXUS specification 15: cross-references are checked against exported symbols, not against another
/// part's records). The error is `UNKNOWN_REFERENCE` and its details list every such use: see
/// `ContentPack::check_vocabulary`. OMEN's own names resolve only if `vocabulary` holds them: add
/// `omen::builtin_vocabulary()`'s symbols to it.
///
/// A pack needs no vocabulary to load or run: `content_pack` asks for none.
pub fn content_pack_checked(v: &Value, vocabulary: &nexus::Vocabulary) -> Result<ContentPack> {
    let pack = content_pack(v)?;
    pack.check_vocabulary(vocabulary)?;
    Ok(pack)
}

/// Parses a declarative JSON graph document into an `omen::GraphDef` (S-02, S-09, S-11).
pub fn parse_graph_def(graph_id: &str, v: &Value) -> Result<GraphDef> {
    // A graph keeps its parts by id, so a second part with the same id would silently replace the first (a node
    // bound to the wrong entity, say). Refuse it here, while both are still visible (found in the sme main-tree
    // review, 2026-12-05).
    for part in ["roles", "nodes", "edges", "constraints", "obligations", "activation_triggers"] {
        let mut seen = std::collections::BTreeSet::new();
        for x in v.get(part).and_then(Value::as_list).into_iter().flatten() {
            if let Some(id) = x.get("id").and_then(Value::as_str) {
                if !seen.insert(id) {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: two {part} have the id {id}")));
                }
            }
        }
    }
    let ver = v.get("version").and_then(Value::as_int).unwrap_or(1) as u32;
    let mut g = GraphDef::new(graph_id, ver);
    if let Some(arcs) = v.get("arcs").and_then(Value::as_list) {
        g.arcs = arcs.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
    }
    if let Some(lp) = v.get("late_result_policy").filter(|x| **x != Value::Null) {
        g.late_result_policy = Some(parse_late_result_policy(&format!("graph {graph_id}"), lp)?);
    }
    match v.get("allow_partial_binding_search") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => g.allow_partial_binding_search = *b,
        Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: allow_partial_binding_search must be a boolean, not {other:?}"))),
    }
    if let Some(comp) = v.get("completion_condition") {
        g.completion_condition = parse_cond(comp)?;
    }
    if let Some(triggers) = v.get("activation_triggers").and_then(Value::as_list) {
        for (idx, t) in triggers.iter().enumerate() {
            let id = t
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("{graph_id}:trigger:{idx}"));
            let event_type = t.get("event_type").and_then(Value::as_str).map(str::to_string);
            let condition = match t.get("condition").filter(|c| **c != Value::Null) {
                Some(c) => Some(parse_cond(c)?),
                None => None,
            };
            let context_map = t
                .get("context_map")
                .and_then(Value::as_map)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            let max_instances = t.get("max_instances").and_then(Value::as_int).map(|n| n.max(0) as u32);
            let cooldown_ticks = t.get("cooldown_ticks").and_then(Value::as_int).unwrap_or(0);
            let dedup_key = t
                .get("dedup_key")
                .and_then(Value::as_list)
                .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            let priority = t.get("priority").and_then(Value::as_int).unwrap_or(0);
            g.activation_triggers.push(GraphTrigger {
                id,
                event_type,
                condition,
                context_map,
                max_instances,
                cooldown_ticks,
                dedup_key,
                priority,
            });
        }
    }
    if let Some(roles) = v.get("roles").and_then(Value::as_list) {
        for r in roles {
            g.add_role(parse_role(r)?);
        }
    }
    if let Some(nodes) = v.get("nodes").and_then(Value::as_list) {
        for n in nodes {
            let nid = nexus::message::req_str(n, "id")?;
            let arc = n.get("arc_id").and_then(Value::as_str).unwrap_or("main");
            let kind = match n.get("kind").and_then(Value::as_str).unwrap_or("narrative") {
                "observe" => NodeKind::Observe,
                "world_action" => NodeKind::WorldAction,
                "host_task" => NodeKind::HostTask,
                "disclose" => NodeKind::Disclose,
                "narrative" => NodeKind::Narrative,
                other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown node kind {other:?}"))),
            };
            let mut nd = NodeDef::new(&nid, arc, kind);
            if let Some(pol) = n.get("policy").and_then(Value::as_str) {
                nd.policy = match pol {
                    "observational" => ControlPolicy::Observational,
                    "emergent" => ControlPolicy::Emergent,
                    "directed" => ControlPolicy::Directed,
                    "scripted" => ControlPolicy::Scripted,
                    _ => ControlPolicy::Hybrid,
                };
            }
            if let Some(p) = n.get("priority").and_then(Value::as_int) {
                nd.priority = p;
            }
            if let Some(c) = n.get("cost").and_then(Value::as_int) {
                nd.cost = c;
            }
            if let Some(rs) = n.get("roles").and_then(Value::as_list) {
                nd.roles = rs.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
            }
            if let Some(ex) = n.get("exclusion_keys").and_then(Value::as_list) {
                nd.exclusion_keys = ex.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
            }
            if let Some(rep) = n.get("repeat") {
                // The scope is the instance unless the content says the limit is per binding (spec 12.1: "once per
                // person"); content written before the scope existed limits per instance.
                let scope = match rep.get("scope").and_then(Value::as_str).unwrap_or("instance") {
                    "instance" => RepeatScope::Instance,
                    "binding" => {
                        let roles: Vec<String> = rep.get("key_roles").and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                        if roles.is_empty() {
                            return Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: a repeat scoped to a binding needs key_roles, the roles whose bound entities the limit counts for")));
                        }
                        RepeatScope::Binding { roles }
                    }
                    other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: unknown repeat scope {other:?}"))),
                };
                nd.repeat = RepeatPolicy {
                    scope,
                    max_count: rep.get("max_count").and_then(Value::as_int).unwrap_or(1).max(1) as u32,
                    cooldown_ticks: rep.get("cooldown_ticks").and_then(Value::as_int).unwrap_or(0),
                    count_on_select: rep.get("count_on_select").and_then(Value::as_bool).unwrap_or(true),
                };
            }
            if let Some(el) = n.get("eligibility") {
                nd.eligibility = parse_cond(el)?;
            }
            if let Some(efs) = n.get("start_effects").and_then(Value::as_list) {
                for ef in efs {
                    nd.start_effects.push(parse_effect(ef)?);
                }
            }
            if let Some(outs) = n.get("outcomes").and_then(Value::as_list) {
                for o in outs {
                    let oid = nexus::message::req_str(o, "id")?;
                    let when = match o.get("when") {
                        Some(w) => parse_cond(w)?,
                        None => CondExpr::Lit(TriBool::True),
                    };
                    let order = o.get("order").and_then(Value::as_int);
                    let mut effects = Vec::new();
                    if let Some(efs) = o.get("effects").and_then(Value::as_list) {
                        for ef in efs {
                            effects.push(parse_effect(ef)?);
                        }
                    }
                    nd.outcomes.push(OutcomeDef { id: oid, when, order, effects });
                }
            }
            if let Some(vis) = n.get("visibility_policy").and_then(Value::as_str) {
                nd.visibility_policy = vis.into();
            }
            parse_timeout(&mut nd, n)?;
            if let Some(p) = n.get("failure_policy").filter(|p| **p != Value::Null) {
                nd.failure_policy = parse_failure_policy(&nid, p)?;
            }
            if let Some(lp) = n.get("late_result_policy").filter(|x| **x != Value::Null) {
                nd.late_result_policy = Some(parse_late_result_policy(&format!("node {nid}"), lp)?);
            }
            if let Some(rule) = n.get("invalidation").filter(|r| **r != Value::Null) {
                nd.invalidation = Some(parse_invalidation(&nid, rule)?);
            }
            g.add_node(nd);
        }
    }
    if let Some(edges) = v.get("edges").and_then(Value::as_list) {
        for e in edges {
            let eid = nexus::message::req_str(e, "id")?;
            let src = nexus::message::req_str(e, "source")?;
            let dst = nexus::message::req_str(e, "target")?;
            let kind = match nexus::message::req_str(e, "kind")?.as_str() {
                "requires" => EdgeKind::Requires,
                "enables" => EdgeKind::Enables,
                "excludes" => EdgeKind::Excludes,
                "invalidates" => EdgeKind::Invalidates,
                "suspends" => EdgeKind::Suspends,
                "resumes" => EdgeKind::Resumes,
                "escalates" => EdgeKind::Escalates,
                "resolves" => EdgeKind::Resolves,
                "recontextualizes" => EdgeKind::Recontextualizes,
                other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown edge kind {other:?}"))),
            };
            let obligation_status = match e.get("status").and_then(Value::as_str) {
                None => None,
                Some(st) => match ObligationStatus::parse(st).filter(|s| s.is_terminal()) {
                    Some(s) => Some(s),
                    None => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("edge {eid}: status {st:?} is not a terminal obligation status"))),
                },
            };
            g.add_edge(EdgeDef {
                id: eid,
                source_node: src,
                target_node: dst,
                source_outcome: e.get("source_outcome").and_then(Value::as_str).map(str::to_string),
                kind,
                token: e.get("token").and_then(Value::as_str).map(str::to_string),
                urgency_delta: e.get("urgency_delta").and_then(Value::as_int).unwrap_or(0),
                obligation_status,
            });
        }
    }
    if let Some(cons) = v.get("constraints").and_then(Value::as_list) {
        for c in cons {
            g.add_constraint(ConstraintDef {
                id: nexus::message::req_str(c, "id")?,
                target_node: c.get("target_node").and_then(Value::as_str).map(str::to_string),
                condition: match c.get("condition") {
                    Some(x) => parse_cond(x)?,
                    None => CondExpr::Lit(TriBool::True),
                },
                hard: c.get("hard").and_then(Value::as_bool).unwrap_or(true),
                soft_penalty: c.get("soft_penalty").and_then(Value::as_int).unwrap_or(0),
                reason_code: c.get("reason_code").and_then(Value::as_str).unwrap_or("CONSTRAINT_BLOCKED").into(),
            });
        }
    }
    if let Some(obs) = v.get("obligations").and_then(Value::as_list) {
        for o in obs {
            let mut esc = Vec::new();
            if let Some(es) = o.get("escalation").and_then(Value::as_list) {
                for step in es {
                    esc.push(EscalationStep {
                        id: nexus::message::req_str(step, "id")?,
                        after_ticks: nexus::message::req_int(step, "after_ticks")?,
                        urgency_delta: step.get("urgency_delta").and_then(Value::as_int).unwrap_or(0),
                        target_node: step.get("target_node").and_then(Value::as_str).map(str::to_string),
                        activate_gate: step.get("activate_gate").and_then(Value::as_str).map(str::to_string),
                    });
                }
            }
            // What the deadline does, when the content says: a disposition and the terminal state it maps to
            // (spec 17), under the names the disposing input uses.
            if let Some(d) = o.get("deadline_disposition").filter(|d| **d != Value::Null) {
                let oid = nexus::message::req_str(o, "id")?;
                if d.as_map().is_none() {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: deadline_disposition must be an object with a disposition and a status")));
                }
                let status = match nexus::message::req_str(d, "status")?.as_str() {
                    "fulfilled" => ObligationStatus::Fulfilled,
                    "broken" => ObligationStatus::Broken,
                    "waived" => ObligationStatus::Waived,
                    "invalidated" => ObligationStatus::Invalidated,
                    other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: a deadline disposition ends the obligation; {other:?} is not a terminal obligation status"))),
                };
                g.deadline_dispositions.insert(oid, crate::schema::DeadlineDisposition { disposition: nexus::message::req_str(d, "disposition")?, status });
            }
            match o.get("priority") {
                None | Some(Value::Null) => {}
                Some(Value::Int(p)) => {
                    g.obligation_priorities.insert(nexus::message::req_str(o, "id")?, *p);
                }
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation priority must be an integer, not {other:?}"))),
            }
            g.add_obligation(ObligationDef {
                id: nexus::message::req_str(o, "id")?,
                open_on: nexus::message::req_str(o, "open_on")?,
                permitted_dispositions: o
                    .get("permitted_dispositions")
                    .and_then(Value::as_list)
                    .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
                deadline_ticks: o.get("deadline_ticks").and_then(Value::as_int).unwrap_or(20),
                escalation: esc,
                closure_required: o.get("closure_required").and_then(Value::as_bool).unwrap_or(true),
            });
        }
    }
    if let Some(ogs) = v.get("outcome_groups").and_then(Value::as_list) {
        for og in ogs {
            let members = og
                .get("members")
                .and_then(Value::as_list)
                .map(|l| {
                    l.iter()
                        .filter_map(|m| Some((m.get("node")?.as_str()?.to_string(), m.get("outcome")?.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            g.outcome_groups.push(OutcomeGroupDef {
                id: nexus::message::req_str(og, "id")?,
                min_count: og.get("min_count").and_then(Value::as_int).unwrap_or(1) as usize,
                max_count: og.get("max_count").and_then(Value::as_int).unwrap_or(1) as usize,
                member_outcomes: members,
            });
        }
    }
    Ok(g)
}

/// A node's timeout (spec 8, 12.2): `"timeout_ticks"`, a positive number of ticks after the occurrence's selection,
/// or after the first `"timeout_after_event"` committed from then; `"timeout_outcome"`, the outcome of the node the
/// deadline commits. An event or an outcome with no `timeout_ticks` is refused.
fn parse_timeout(nd: &mut NodeDef, n: &Value) -> Result<()> {
    let bad = |m: &str| NexusError::new(ErrorCode::InvalidSchema, format!("node {}: {m}", nd.id));
    let text = |key: &str| -> Result<Option<String>> {
        match n.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Str(s)) => Ok(Some(s.clone())),
            Some(_) => Err(bad(&format!("{key} must be a string"))),
        }
    };
    nd.timeout_ticks = match n.get("timeout_ticks") {
        None | Some(Value::Null) => None,
        Some(Value::Int(t)) if *t > 0 => Some(*t),
        Some(_) => return Err(bad("timeout_ticks must be a positive number of ticks")),
    };
    nd.timeout_after_event = text("timeout_after_event")?;
    nd.timeout_outcome = text("timeout_outcome")?;
    if nd.timeout_ticks.is_none() && (nd.timeout_after_event.is_some() || nd.timeout_outcome.is_some()) {
        return Err(bad("a timeout's event or outcome needs timeout_ticks"));
    }
    Ok(())
}

/// A node's invalidation rule (spec 8): `{"when": condition, "states": ["selected" | "active" | "suspended", ..]}`.
/// With no states the rule applies in all three; a terminal state is not one an occurrence can be invalidated from.
fn parse_invalidation(nid: &str, v: &Value) -> Result<InvalidationRule> {
    let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: invalidation {m}"));
    let when = parse_cond(v.get("when").ok_or_else(|| bad("needs a condition in \"when\"".into()))?)?;
    let states = match v.get("states") {
        None | Some(Value::Null) => InvalidationRule::ALL_STATES.to_vec(),
        Some(Value::List(l)) => l
            .iter()
            .map(|x| {
                let name = x.as_str().ok_or_else(|| bad("states lists occurrence states".into()))?;
                match OccurrenceStatus::parse(name) {
                    Some(st) if InvalidationRule::ALL_STATES.contains(&st) => Ok(st),
                    _ => Err(bad(format!("state {name:?} is not one an occurrence can be invalidated from (selected, active, suspended)"))),
                }
            })
            .collect::<Result<_>>()?,
        Some(_) => return Err(bad("states must be a list".into())),
    };
    Ok(InvalidationRule { when, states })
}

/// A role definition (spec 11: "entity type, minimum and maximum cardinality, ... binding scope, distinctness
/// constraints, availability requirements, and replacement policy"):
///
/// `{"id", "entity_type", "mode": "dynamic" | "fixed" | "context" | "inherited" | "collective", "entity" (fixed),
/// "context_key" (context), "from_node", "from_role" (inherited), "min_cardinality", "max_cardinality",
/// "distinct_from": [role ids], "require_available", "replacement_allowed", "required_fact", "hold"}`.
///
/// The mode is `dynamic` when the data names none; a mode the loader does not know is refused, never read as
/// `dynamic`. Cardinality is one to one unless said; a minimum above the maximum, a negative minimum or a maximum of
/// none is refused. An entity must be available and a role may be given to another unless the data says `false`.
fn parse_role(r: &Value) -> Result<RoleDef> {
    let rid = nexus::message::req_str(r, "id")?;
    let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, format!("role {rid}: {m}"));
    let etype = r.get("entity_type").and_then(Value::as_str).unwrap_or("individual");
    let mut rd = RoleDef::dynamic(&rid, etype);
    rd.mode = match r.get("mode") {
        None | Some(Value::Null) => RoleMode::Dynamic,
        Some(Value::Str(mode)) => match mode.as_str() {
            "dynamic" => RoleMode::Dynamic,
            "fixed" => RoleMode::Fixed(nexus::message::req_str(r, "entity")?),
            "context" => RoleMode::Context(nexus::message::req_str(r, "context_key")?),
            "inherited" => RoleMode::Inherited {
                from_node: nexus::message::req_str(r, "from_node").map_err(|_| bad("an inherited role names the node it inherits from in \"from_node\"".into()))?,
                role_id: nexus::message::req_str(r, "from_role").map_err(|_| bad("an inherited role names the role it inherits in \"from_role\"".into()))?,
            },
            "collective" => RoleMode::Collective,
            other => return Err(bad(format!("unknown role mode {other:?}; the modes are dynamic, fixed, context, inherited and collective"))),
        },
        Some(_) => return Err(bad("mode must be a string".into())),
    };
    let count = |key: &str, default: usize| -> Result<usize> {
        match r.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Int(n)) if *n >= 0 => Ok(*n as usize),
            Some(other) => Err(bad(format!("{key} must be a whole number of entities, not {other:?}"))),
        }
    };
    rd.min_cardinality = count("min_cardinality", 1)?;
    rd.max_cardinality = count("max_cardinality", rd.min_cardinality.max(1))?;
    if rd.max_cardinality == 0 || rd.min_cardinality > rd.max_cardinality {
        return Err(bad(format!("cardinality {}..{} binds no entity or more at least than at most", rd.min_cardinality, rd.max_cardinality)));
    }
    let flag = |key: &str, default: bool| -> Result<bool> {
        match r.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(other) => Err(bad(format!("{key} must be true or false, not {other:?}"))),
        }
    };
    rd.binding_scope = match r.get("binding_scope") {
        None | Some(Value::Null) => BindingScope::Instance,
        Some(Value::Str(s)) => match s.as_str() {
            "occurrence" => BindingScope::Occurrence,
            "arc" => BindingScope::Arc,
            "instance" => BindingScope::Instance,
            other => return Err(bad(format!("unknown binding_scope {other:?}; expected occurrence, arc, or instance"))),
        },
        Some(other) => return Err(bad(format!("binding_scope must be a string, not {other:?}"))),
    };
    rd.require_available = flag("require_available", true)?;
    rd.replacement_allowed = flag("replacement_allowed", true)?;
    rd.distinct_from = match r.get("distinct_from") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::List(l)) => l.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| bad("distinct_from lists role ids".into()))).collect::<Result<_>>()?,
        Some(_) => return Err(bad("distinct_from must be a list of role ids".into())),
    };
    if let Some(fact) = r.get("required_fact").and_then(Value::as_str) {
        rd.required_fact = Some(fact.into());
    }
    if let Some(h) = r.get("hold").filter(|h| **h != Value::Null) {
        let refuses: Vec<String> = h.get("refuses").and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        if refuses.is_empty() {
            return Err(bad("a hold must refuse at least one operation".into()));
        }
        rd.hold = Some(crate::schema::RoleHold { refuses, reason: h.get("reason").and_then(Value::as_str).unwrap_or("").to_string() });
    }
    Ok(rd)
}

pub fn parse_cond(v: &Value) -> Result<CondExpr> {
    let op = nexus::message::req_str(v, "op")?;
    match op.as_str() {
        "lit" => match v.get("value").and_then(Value::as_str) {
            Some("true") => Ok(CondExpr::Lit(TriBool::True)),
            Some("false") => Ok(CondExpr::Lit(TriBool::False)),
            Some("unknown") => Ok(CondExpr::Lit(TriBool::Unknown)),
            _ => Err(NexusError::new(ErrorCode::InvalidSchema, "lit.value must be true|false|unknown")),
        },
        "all" => {
            let args = v.get("args").and_then(Value::as_list).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "all.args must be list"))?;
            Ok(CondExpr::All(args.iter().map(parse_cond).collect::<Result<_>>()?))
        }
        "any" => {
            let args = v.get("args").and_then(Value::as_list).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "any.args must be list"))?;
            Ok(CondExpr::Any(args.iter().map(parse_cond).collect::<Result<_>>()?))
        }
        "not" => Ok(CondExpr::Not(Box::new(parse_cond(nexus::message::req(v, "arg")?)?))),
        "available" => Ok(CondExpr::EntityAvailable { role: nexus::message::req_str(v, "role")? }),
        "knows" => Ok(CondExpr::ObserverKnows { observer_role: nexus::message::req_str(v, "observer")?, fact_id: nexus::message::req_str(v, "fact")? }),
        "relationship_at_least" => Ok(CondExpr::RelationshipAtLeast {
            source_role: nexus::message::req_str(v, "source")?,
            target_role: nexus::message::req_str(v, "target")?,
            dimension: nexus::message::req_str(v, "dimension")?,
            min_value: nexus::message::req_int(v, "value")?,
        }),
        "fact_equals" => Ok(CondExpr::WorldFactEquals { key: nexus::message::req_str(v, "key")?, value: nexus::message::req(v, "value")?.clone() }),
        "event_occurred" => {
            // An event of the type was seen. A condition on an event in a context, or on its payload, is
            // `event_matched`: one name for one condition (rule 2).
            if let Some(part) = ["scope", "role", "role_id", "payload_equals"].into_iter().find(|k| v.get(k).is_some()) {
                return Err(NexusError::new(ErrorCode::InvalidSchema, format!("event_occurred takes no {part}: a condition on an event's context or payload is event_matched")));
            }
            Ok(CondExpr::EventOccurred { event_type: nexus::message::req_str(v, "event_type")? })
        }
        "event_matched" => parse_event_matched(v, nexus::message::req_str(v, "event_type")?),
        "event_within" => Ok(CondExpr::EventWithin { event_type: nexus::message::req_str(v, "event_type")?, ticks: nexus::message::req_int(v, "ticks")? }),
        "attr_equals" => Ok(CondExpr::EntityAttrEquals { role: nexus::message::req_str(v, "role")?, key: nexus::message::req_str(v, "key")?, value: nexus::message::req(v, "value")?.clone() }),
        "outcome_is" => Ok(CondExpr::NodeOutcomeIs { node_id: nexus::message::req_str(v, "node")?, outcome_id: nexus::message::req_str(v, "outcome")? }),
        "obligation_is" => Ok(CondExpr::ObligationIs { obligation_def_id: nexus::message::req_str(v, "obligation")?, status: obligation_status(v)? }),
        "latest_obligation_is" => Ok(CondExpr::LatestObligationIs { obligation_def_id: nexus::message::req_str(v, "obligation")?, status: obligation_status(v)? }),
        "gate_active" => Ok(CondExpr::GateActive { gate_id: nexus::message::req_str(v, "gate_id")? }),
        "has_assertion" => Ok(CondExpr::HasAssertion { proposition: nexus::message::req_str(v, "proposition")? }),
        "disclosed" => Ok(CondExpr::AudienceDisclosed { audience_id: nexus::message::req_str(v, "audience")?, content_ref: nexus::message::req_str(v, "content")? }),
        "tick_at_least" => Ok(CondExpr::TickAtLeast(nexus::message::req_int(v, "tick")?)),
        "all_obligations_disposed" => Ok(CondExpr::AllObligationsDisposed),
        "request_result_is" => Ok(CondExpr::RequestResultIs { expected: nexus::message::req_str(v, "value")? }),
        other => Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown condition op {other:?}"))),
    }
}

/// `{"op": "event_matched", "event_type": .., "scope": "global" | "instance" | "role", "role": .., "payload_equals":
/// {..}}`: the scope is `global` unless said; `role` names the role for the `role` scope and for no other.
fn parse_event_matched(v: &Value, event_type: String) -> Result<CondExpr> {
    let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, format!("event_matched on {event_type}: {m}"));
    if v.get("role_id").is_some() {
        return Err(bad("the role is named by \"role\"".into()));
    }
    let role_id = match v.get("role") {
        None | Some(Value::Null) => None,
        Some(Value::Str(role)) => Some(role.clone()),
        Some(_) => return Err(bad("role must be a role id".into())),
    };
    let scope = match v.get("scope").and_then(Value::as_str).unwrap_or("global") {
        "global" => EventScope::Global,
        "instance" => EventScope::Instance,
        "role" => EventScope::Role,
        other => return Err(bad(format!("unknown scope {other:?}"))),
    };
    if (scope == EventScope::Role) != role_id.is_some() {
        return Err(bad("the role scope names its role, and no other scope names one".into()));
    }
    let payload_equals = match v.get("payload_equals") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Map(m)) => m.clone(),
        Some(_) => return Err(bad("payload_equals must be an object of field and value".into())),
    };
    let consume = match v.get("consume") {
        None | Some(Value::Null) => None,
        Some(Value::Str(c)) => Some(c.clone()),
        Some(_) => return Err(bad("consume names the consumption scope, a string".into())),
    };
    Ok(CondExpr::EventMatched { event_type, scope, role_id, payload_equals, consume })
}

fn obligation_status(v: &Value) -> Result<ObligationStatus> {
    Ok(match v.get("status").and_then(Value::as_str).unwrap_or("open") {
        "open" => ObligationStatus::Open,
        "suspended" => ObligationStatus::Suspended,
        "fulfilled" => ObligationStatus::Fulfilled,
        "broken" => ObligationStatus::Broken,
        "waived" => ObligationStatus::Waived,
        "invalidated" => ObligationStatus::Invalidated,
        other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown obligation status {other:?}"))),
    })
}

fn parse_effect(v: &Value) -> Result<NarrativeEffect> {
    let ty = nexus::message::req_str(v, "type")?;
    match ty.as_str() {
        "establish_assertion" => Ok(NarrativeEffect::EstablishAssertion {
            proposition: nexus::message::req_str(v, "proposition")?,
            perspective: v.get("perspective").and_then(Value::as_str).unwrap_or("narrator").into(),
        }),
        "open_obligation" => Ok(NarrativeEffect::OpenObligation { obligation_def_id: nexus::message::req_str(v, "obligation")? }),
        "dispose_obligation" => Ok(NarrativeEffect::DisposeObligation {
            obligation_def_id: nexus::message::req_str(v, "obligation")?,
            disposition: nexus::message::req_str(v, "disposition")?,
            terminal_status: match v.get("status").and_then(Value::as_str).unwrap_or("fulfilled") {
                "broken" => ObligationStatus::Broken,
                "waived" => ObligationStatus::Waived,
                "invalidated" => ObligationStatus::Invalidated,
                _ => ObligationStatus::Fulfilled,
            },
        }),
        "request_world_action" => Ok(NarrativeEffect::RequestWorldAction {
            action_type: nexus::message::req_str(v, "action")?,
            actor_role: v.get("actor").and_then(Value::as_str).map(str::to_string),
            parameters: v.get("parameters").cloned().unwrap_or(Value::Map(BTreeMap::new())),
        }),
        "request_disclosure" => Ok(NarrativeEffect::RequestDisclosure {
            audience_id: nexus::message::req_str(v, "audience")?,
            content_ref: nexus::message::req_str(v, "content")?,
            parameters: v.get("parameters").cloned().unwrap_or(Value::Map(BTreeMap::new())),
        }),
        "set_gate" => Ok(NarrativeEffect::SetGate { gate_id: nexus::message::req_str(v, "gate")? }),
        "clear_gate" => Ok(NarrativeEffect::ClearGate { gate_id: nexus::message::req_str(v, "gate")? }),
        "supersede_assertion" => Ok(NarrativeEffect::SupersedeAssertion {
            old_proposition: nexus::message::req_str(v, "old")?,
            new_proposition: nexus::message::req_str(v, "new")?,
            perspective: v.get("perspective").and_then(Value::as_str).unwrap_or("narrator").into(),
        }),
        "request_host_task" => Ok(NarrativeEffect::RequestHostTask {
            task_type: nexus::message::req_str(v, "task")?,
            parameters: v.get("parameters").cloned().unwrap_or(Value::Map(BTreeMap::new())),
        }),
        "adjust_urgency" => Ok(NarrativeEffect::AdjustUrgency { node_id: nexus::message::req_str(v, "node")?, delta: nexus::message::req_int(v, "delta")? }),
        other => Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown narrative effect type {other:?}"))),
    }
}

/// A node's failure policy: `"fail"`, `"suspend"`, `"invalidate"`, or a map with `kind` and, for `retry`, a positive
/// `max_attempts`, for `resolve`, the `outcome` it commits (spec 8, 16.1). Substitution is not built and is refused.
fn parse_failure_policy(nid: &str, v: &Value) -> Result<FailurePolicy> {
    let bad = |what: String| Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: failure_policy {what}")));
    let kind = match v {
        Value::Str(k) => k.clone(),
        Value::Map(_) => match v.get("kind").and_then(Value::as_str) {
            Some(k) => k.to_string(),
            None => return bad("needs a kind".into()),
        },
        _ => return bad("is a kind or a map with a kind".into()),
    };
    match kind.as_str() {
        "fail" => Ok(FailurePolicy::Fail),
        "suspend" => Ok(FailurePolicy::Suspend),
        "invalidate" => Ok(FailurePolicy::Invalidate),
        "retry" => match v.get("max_attempts").and_then(Value::as_int) {
            Some(n) if n >= 1 => Ok(FailurePolicy::Retry { max_attempts: n as u32 }),
            _ => bad("retry needs max_attempts of at least 1".into()),
        },
        "resolve" => match v.get("outcome").and_then(Value::as_str) {
            Some(o) => Ok(FailurePolicy::Resolve { outcome: o.into() }),
            None => bad("resolve needs the outcome it commits".into()),
        },
        "substitute" => {
            let role = match v.get("role") {
                None | Some(Value::Null) => String::new(),
                Some(Value::Str(s)) => s.clone(),
                Some(_) => return bad("substitute role must be a string".into()),
            };
            let max_substitutions = match v.get("max_substitutions") {
                None | Some(Value::Null) => 1u32,
                Some(Value::Int(n)) if *n >= 1 => *n as u32,
                Some(_) => return bad("substitute needs max_substitutions of at least 1".into()),
            };
            Ok(FailurePolicy::Substitute { role, max_substitutions })
        }
        other => bad(format!("{other:?} is not fail, retry, resolve, suspend, substitute or invalidate")),
    }
}

/// Parses a configurable late-result disposition (spec 16.2): `"journal_only"`, or a map with `kind` in
/// `"journal_only"`, `"set_gate"`, `"establish_assertion"`, or `"compensate"`.
fn parse_late_result_policy(where_at: &str, v: &Value) -> Result<LateResultPolicy> {
    let bad = |what: String| Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_at}: late_result_policy {what}")));
    let kind = match v {
        Value::Str(k) => k.clone(),
        Value::Map(_) => match v.get("kind").and_then(Value::as_str) {
            Some(k) => k.to_string(),
            None => return bad("needs a kind".into()),
        },
        _ => return bad("must be a kind string or a map with a kind".into()),
    };
    match kind.as_str() {
        "journal_only" => Ok(LateResultPolicy::JournalOnly),
        "set_gate" => match v.get("gate").or_else(|| v.get("gate_id")).and_then(Value::as_str) {
            Some(g) if !g.is_empty() => Ok(LateResultPolicy::SetGate { gate_id: g.into() }),
            _ => bad("set_gate needs a non-empty \"gate\"".into()),
        },
        "establish_assertion" => match v.get("proposition").and_then(Value::as_str) {
            Some(prop) if !prop.is_empty() => Ok(LateResultPolicy::EstablishAssertion {
                proposition: prop.into(),
                perspective: v.get("perspective").and_then(Value::as_str).unwrap_or("narrator").into(),
            }),
            _ => bad("establish_assertion needs a non-empty \"proposition\"".into()),
        },
        "compensate" => {
            let target_adapter = v.get("target_adapter").and_then(Value::as_str).unwrap_or("world");
            if !matches!(target_adapter, "world" | "host" | "disclosure") {
                return bad(format!("compensate target_adapter {target_adapter:?} must be world, host, or disclosure"));
            }
            let action_type = match v.get("action").and_then(Value::as_str) {
                Some(a) if !a.is_empty() => a.to_string(),
                _ => return bad("compensate needs a non-empty \"action\"".into()),
            };
            let parameters = v.get("parameters").cloned().unwrap_or_else(|| Value::Map(BTreeMap::new()));
            Ok(LateResultPolicy::Compensate { target_adapter: target_adapter.into(), action_type, parameters })
        }
        other => bad(format!("{other:?} is not journal_only, set_gate, establish_assertion, or compensate")),
    }
}
