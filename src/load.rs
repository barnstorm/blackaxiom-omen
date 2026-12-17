//! Loading OMEN content from declarative data: a graph document (the authoring tool's JSON form) into a `GraphDef`,
//! and a whole content pack, so a host can run graphs without the authoring tool (spec 6, 7, S-02, S-09, S-11).
//!
//! Nothing is silently coerced or discarded: unknown fields fail `INVALID_SCHEMA`, specified-but-unsupported fields
//! fail `UNSUPPORTED`, and malformed values fail `INVALID_SCHEMA` (OM-R04.T2, OM-R04.T3).

use crate::logic::{CondExpr, EventScope, TriBool};
use crate::schema::{
    AssertionKind, BindingCorrelation, BindingScope, ConstraintDef, ConstraintPhase, ConstraintScope, ConstraintSeverity, ContentPack, ControlPolicy, EdgeDef, EdgeKind, EdgeScope, EscalationStep, FailurePolicy,
    GraphDef, GraphTrigger, InvalidationRule, LateResultPolicy, NarrativeEffect, NodeDef, NodeKind, ObligationDef, ObligationResolutionCondition,
    MilestoneFallback, OutcomeDef, OutcomeGroupDef, RepeatPolicy, RepeatScope, ResolutionScope, RoleDef, RoleMode, ScriptedAlternate, SuspensionPolicy,
};
use crate::state::{ObligationStatus, OccurrenceStatus};
use nexus::{ErrorCode, NexusError, Result, Value};
use std::collections::BTreeMap;

/// The normative default content schema version (approved `SPECIFICATION.md` 1.0): packs that omit `schema_version`
/// are read as version 1 (OM-R04.T1).
pub const DEFAULT_CONTENT_SCHEMA_VERSION: i64 = 1;

/// The highest content schema version this loader reads (spec 7). Version 1 is the approved graph document of
/// `SPECIFICATION.md` 1.0. Version 2 is **experimental** (proposed `omen_addendum_01.md`) and adds a graph's
/// `activation_triggers` and an obligation's `deadline_disposition` and `priority`.
pub const CONTENT_SCHEMA_VERSION: i64 = 2;

fn reject_unknown_keys(where_at: &str, v: &Value, allowed: &[&str], unsupported: &[&str]) -> Result<()> {
    let Some(m) = v.as_map() else {
        return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_at}: expected a map/object")));
    };
    for key in m.keys() {
        let k = key.as_str();
        if unsupported.contains(&k) {
            return Err(NexusError::new(
                ErrorCode::Unsupported,
                format!("{where_at}: field {k:?} is specified but unsupported by this runtime"),
            ));
        }
        if !allowed.contains(&k) {
            return Err(NexusError::new(
                ErrorCode::InvalidSchema,
                format!("{where_at}: unknown field {k:?}"),
            ));
        }
    }
    Ok(())
}

fn str_list(where_at: &str, v: &Value, key: &str) -> Result<Vec<String>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::List(l)) => l
            .iter()
            .map(|x| {
                x.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("{where_at}: {key} entries must be strings, got {x:?}")))
            })
            .collect(),
        Some(other) => Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_at}: {key} must be a list of strings, got {other:?}"))),
    }
}

fn parse_suspension_policy(where_at: &str, s: &str) -> Result<SuspensionPolicy> {
    match s {
        "continue" | "let_run" => Ok(SuspensionPolicy::Continue),
        "hold" => Ok(SuspensionPolicy::Hold),
        "cancel" => Ok(SuspensionPolicy::Cancel),
        other => Err(NexusError::new(
            ErrorCode::InvalidSchema,
            format!("{where_at}: unknown suspension_policy {other:?} (expected continue, hold, or cancel)"),
        )),
    }
}

fn parse_control_policy(where_at: &str, s: &str) -> Result<ControlPolicy> {
    match s {
        "observational" => Ok(ControlPolicy::Observational),
        "emergent" => Ok(ControlPolicy::Emergent),
        "hybrid" => Ok(ControlPolicy::Hybrid),
        "directed" => Ok(ControlPolicy::Directed),
        "scripted" => Ok(ControlPolicy::Scripted),
        other => Err(NexusError::new(
            ErrorCode::InvalidSchema,
            format!("{where_at}: unknown control policy {other:?}; expected observational, emergent, hybrid, directed, or scripted"),
        )),
    }
}

/// The experimental schema version 2 parts that `graph` uses, each named.
pub fn version_2_parts(graph: &Value) -> Vec<String> {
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
/// document}}`. Omitted `schema_version` defaults to version 1 (`DEFAULT_CONTENT_SCHEMA_VERSION`). A pack declaring
/// version 2 runs explicitly as experimental (`ContentPack::is_experimental() == true`). A version this loader does
/// not know, or version 1 (explicit or omitted) using a version 2 part, is refused as `INCOMPATIBLE_VERSION`.
pub fn content_pack(v: &Value) -> Result<ContentPack> {
    let bad = |m: &str| NexusError::new(ErrorCode::InvalidSchema, format!("content pack: {m}"));
    reject_unknown_keys(
        "content pack",
        v,
        &["format", "format_version", "pack_id", "version", "schema_version", "required_capabilities", "graphs"],
        &["dependencies", "predicate_extensions", "action_schemas", "definition_files"],
    )?;
    // The readable package names its format (SCRIBE writes "omen.content_pack"); another format is not this pack.
    match v.get("format") {
        None | Some(Value::Null) => {}
        Some(Value::Str(f)) if f == "omen.content_pack" => {}
        Some(other) => return Err(bad(&format!("format must be \"omen.content_pack\", not {other:?}"))),
    }
    let schema_version = match v.get("schema_version") {
        None | Some(Value::Null) => DEFAULT_CONTENT_SCHEMA_VERSION,
        Some(Value::Int(n)) if (1..=CONTENT_SCHEMA_VERSION).contains(n) => *n,
        Some(Value::Int(n)) => {
            return Err(NexusError::new(
                ErrorCode::IncompatibleVersion,
                format!("content pack: schema version {n}; this loader reads 1 to {CONTENT_SCHEMA_VERSION}"),
            ));
        }
        Some(_) => return Err(bad("schema_version must be an integer")),
    };
    // The package's own format version states the schema it is written in; it must agree with schema_version.
    if let (Some(Value::Int(f)), Some(Value::Int(s))) = (v.get("format_version"), v.get("schema_version")) {
        if f != s {
            return Err(bad(&format!("format_version {f} disagrees with schema_version {s}")));
        }
    }
    let graphs_map = match v.get("graphs") {
        None | Some(Value::Null) => None,
        Some(Value::Map(m)) => Some(m),
        Some(_) => return Err(bad("graphs must be a map of graph_id -> graph definition")),
    };
    if schema_version < 2 {
        for (gid, def) in graphs_map.into_iter().flatten() {
            if let Some(part) = version_2_parts(def).first() {
                return Err(NexusError::new(
                    ErrorCode::IncompatibleVersion,
                    format!("content pack: graph {gid} uses {part}, which experimental schema version 2 adds; the pack declares version {schema_version}"),
                ));
            }
        }
    }
    let pack_id = v.get("pack_id").and_then(Value::as_str).ok_or_else(|| bad("pack_id"))?;
    let version = match v.get("version") {
        None | Some(Value::Null) => "1",
        Some(Value::Str(s)) => s.as_str(),
        Some(_) => return Err(bad("version must be a string")),
    };
    let mut pack = ContentPack::new(pack_id, version);
    pack.schema_version = schema_version;
    pack.required_capabilities = str_list("content pack", v, "required_capabilities")?.into_iter().collect();
    for (gid, def) in graphs_map.into_iter().flatten() {
        pack.add_graph(parse_graph_def(gid, def)?);
    }
    Ok(pack)
}

/// A content pack from data, as `content_pack` loads it, refused when it uses a shared name that `vocabulary` does
/// not define (NEXUS specification 15).
pub fn content_pack_checked(v: &Value, vocabulary: &nexus::Vocabulary) -> Result<ContentPack> {
    let pack = content_pack(v)?;
    pack.check_vocabulary(vocabulary)?;
    Ok(pack)
}

/// Parses a declarative JSON graph document into an `omen::GraphDef` (S-02, S-09, S-11).
pub fn parse_graph_def(graph_id: &str, v: &Value) -> Result<GraphDef> {
    let where_g = format!("graph {graph_id}");
    reject_unknown_keys(
        &where_g,
        v,
        &[
            "id",
            "doc_kind",
            "version",
            "arcs",
            "roles",
            "nodes",
            "edges",
            "constraints",
            "obligations",
            "outcome_groups",
            "default_policy",
            "arc_policies",
            "constraint_fallback",
            "suspension_policy",
            "late_result_policy",
            "allow_partial_binding_search",
            "completion_condition",
            "activation_triggers",
        ],
        &[],
    )?;
    for part in ["roles", "nodes", "edges", "constraints", "obligations", "activation_triggers", "outcome_groups"] {
        let mut seen = std::collections::BTreeSet::new();
        if let Some(val) = v.get(part).filter(|x| **x != Value::Null) {
            let Some(list) = val.as_list() else {
                return Err(NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: {part} must be a list")));
            };
            for x in list {
                if let Some(id) = x.get("id").and_then(Value::as_str) {
                    if !seen.insert(id) {
                        return Err(NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: two {part} have the id {id}")));
                    }
                }
            }
        }
    }
    let ver = match v.get("version") {
        None | Some(Value::Null) => 1u32,
        Some(Value::Int(n)) if *n >= 1 => *n as u32,
        Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: version must be a positive integer, got {other:?}"))),
    };
    let mut g = GraphDef::new(graph_id, ver);
    g.arcs = str_list(&where_g, v, "arcs")?;
    if let Some(dp) = v.get("default_policy").filter(|x| **x != Value::Null) {
        let s = dp.as_str().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: default_policy must be a string")))?;
        g.default_policy = parse_control_policy(&where_g, s)?;
    }
    if let Some(ap) = v.get("arc_policies").filter(|x| **x != Value::Null) {
        let Some(m) = ap.as_map() else {
            return Err(NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: arc_policies must be a map of arc_id -> policy")));
        };
        for (arc_id, pol_val) in m {
            let s = pol_val.as_str().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: arc_policies[{arc_id:?}] must be a string")))?;
            g.arc_policies.insert(arc_id.to_string(), parse_control_policy(&format!("{where_g} arc {arc_id}"), s)?);
        }
    }
    if let Some(cf) = v.get("constraint_fallback").filter(|x| **x != Value::Null) {
        g.constraint_fallback = parse_milestone_fallback(&format!("{where_g} constraint_fallback"), cf)?;
    }
    if let Some(sp) = v.get("suspension_policy").filter(|x| **x != Value::Null) {
        let s = sp.as_str().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: suspension_policy must be a string")))?;
        g.suspension_policy = parse_suspension_policy(&where_g, s)?;
    }
    if let Some(lp) = v.get("late_result_policy").filter(|x| **x != Value::Null) {
        g.late_result_policy = Some(parse_late_result_policy(&where_g, lp)?);
    }
    match v.get("allow_partial_binding_search") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => g.allow_partial_binding_search = *b,
        Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("graph {graph_id}: allow_partial_binding_search must be a boolean, not {other:?}"))),
    }
    if let Some(comp) = v.get("completion_condition").filter(|x| **x != Value::Null) {
        g.completion_condition = parse_cond(comp)?;
    }
    if let Some(triggers) = v.get("activation_triggers").and_then(Value::as_list) {
        for (idx, t) in triggers.iter().enumerate() {
            let where_t = format!("graph {graph_id} trigger #{idx}");
            reject_unknown_keys(
                &where_t,
                t,
                &["id", "event_type", "condition", "context_map", "max_instances", "cooldown_ticks", "dedup_key", "priority"],
                &[],
            )?;
            let id = match t.get("id") {
                None | Some(Value::Null) => format!("{graph_id}:trigger:{idx}"),
                Some(Value::Str(s)) => s.to_string(),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_t}: id must be a string"))),
            };
            let event_type = match t.get("event_type") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("trigger {id}: event_type must be a string"))),
            };
            let condition = match t.get("condition").filter(|c| **c != Value::Null) {
                Some(c) => Some(parse_cond(c)?),
                None => None,
            };
            let context_map = match t.get("context_map") {
                None | Some(Value::Null) => BTreeMap::new(),
                Some(Value::Map(m)) => m
                    .iter()
                    .map(|(k, val)| {
                        val.as_str()
                            .map(|s| (k.to_string(), s.to_string()))
                            .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("trigger {id}: context_map[{k:?}] must be a string")))
                    })
                    .collect::<Result<_>>()?,
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("trigger {id}: context_map must be a map"))),
            };
            let max_instances = match t.get("max_instances") {
                None | Some(Value::Null) => None,
                Some(Value::Int(n)) if *n >= 0 => Some(*n as u32),
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("trigger {id}: max_instances must be a non-negative integer, got {other:?}"))),
            };
            let cooldown_ticks = match t.get("cooldown_ticks") {
                None | Some(Value::Null) => 0,
                Some(Value::Int(n)) if *n >= 0 => *n,
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("trigger {id}: cooldown_ticks must be a non-negative integer, got {other:?}"))),
            };
            let dedup_key = str_list(&format!("trigger {id}"), t, "dedup_key")?;
            let priority = match t.get("priority") {
                None | Some(Value::Null) => 0,
                Some(Value::Int(p)) => *p,
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("trigger {id}: priority must be an integer, got {other:?}"))),
            };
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
            let where_n = format!("node {nid}");
            reject_unknown_keys(
                &where_n,
                n,
                &[
                    "id",
                    "version",
                    "arc_id",
                    "kind",
                    "policy",
                    "priority",
                    "cost",
                    "roles",
                    "exclusion_keys",
                    "repeat",
                    "eligibility",
                    "invalidation",
                    "timeout_ticks",
                    "timeout_after_event",
                    "timeout_outcome",
                    "failure_policy",
                    "suspension_policy",
                    "alternate_disposition",
                    "late_result_policy",
                    "start_effects",
                    "outcomes",
                    "visibility_policy",
                ],
                &["triggers", "obligation_rules", "timeout"],
            )?;
            let arc = match n.get("arc_id") {
                None | Some(Value::Null) => "main",
                Some(Value::Str(s)) => s.as_str(),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: arc_id must be a string"))),
            };
            let kind = match n.get("kind") {
                None | Some(Value::Null) => NodeKind::Narrative,
                Some(Value::Str(s)) => match s.as_str() {
                    "observe" => NodeKind::Observe,
                    "world_action" => NodeKind::WorldAction,
                    "host_task" => NodeKind::HostTask,
                    "disclose" => NodeKind::Disclose,
                    "narrative" => NodeKind::Narrative,
                    other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown node kind {other:?}"))),
                },
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: kind must be a string"))),
            };
            let mut nd = NodeDef::new(&nid, arc, kind);
            // Spec 13: most specific explicit policy applies (node > arc > graph default).
            match n.get("policy") {
                None | Some(Value::Null) => {
                    nd.explicit_policy = None;
                    nd.policy = g.arc_policies.get(arc).copied().unwrap_or(g.default_policy);
                }
                Some(Value::Str(pol)) => {
                    let parsed = parse_control_policy(&where_n, pol)?;
                    nd.explicit_policy = Some(parsed);
                    nd.policy = parsed;
                }
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: policy must be a string"))),
            }
            if let Some(p) = n.get("priority").filter(|x| **x != Value::Null) {
                nd.priority = p.as_int().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: priority must be an integer")))?;
            }
            if let Some(c) = n.get("cost").filter(|x| **x != Value::Null) {
                nd.cost = c.as_int().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: cost must be an integer")))?;
            }
            nd.roles = str_list(&where_n, n, "roles")?;
            nd.exclusion_keys = str_list(&where_n, n, "exclusion_keys")?;
            if let Some(rep) = n.get("repeat").filter(|x| **x != Value::Null) {
                reject_unknown_keys(
                    &format!("{where_n} repeat"),
                    rep,
                    &["scope", "key_roles", "max_count", "cooldown_ticks", "count_on_select"],
                    &["reset_policy"],
                )?;
                let scope = match rep.get("scope") {
                    None | Some(Value::Null) => RepeatScope::Instance,
                    Some(Value::Str(s)) => match s.as_str() {
                        "instance" => RepeatScope::Instance,
                        "binding" => {
                            let roles = str_list(&format!("{where_n} repeat"), rep, "key_roles")?;
                            if roles.is_empty() {
                                return Err(NexusError::new(
                                    ErrorCode::InvalidSchema,
                                    format!("node {nid}: a repeat scoped to a binding needs key_roles, the roles whose bound entities the limit counts for"),
                                ));
                            }
                            RepeatScope::Binding { roles }
                        }
                        other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: unknown repeat scope {other:?}"))),
                    },
                    Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: repeat.scope must be a string"))),
                };
                let max_count = match rep.get("max_count") {
                    None | Some(Value::Null) => 1u32,
                    Some(Value::Int(m)) if *m >= 1 => *m as u32,
                    Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: repeat.max_count must be >= 1, got {other:?}"))),
                };
                let cooldown_ticks = match rep.get("cooldown_ticks") {
                    None | Some(Value::Null) => 0,
                    Some(Value::Int(t)) if *t >= 0 => *t,
                    Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: repeat.cooldown_ticks must be >= 0, got {other:?}"))),
                };
                let count_on_select = match rep.get("count_on_select") {
                    None | Some(Value::Null) => true,
                    Some(Value::Bool(b)) => *b,
                    Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: repeat.count_on_select must be a boolean, got {other:?}"))),
                };
                nd.repeat = RepeatPolicy { scope, max_count, cooldown_ticks, count_on_select };
            }
            if let Some(el) = n.get("eligibility").filter(|x| **x != Value::Null) {
                nd.eligibility = parse_cond(el)?;
            }
            if let Some(efs) = n.get("start_effects").filter(|x| **x != Value::Null) {
                let Some(list) = efs.as_list() else {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: start_effects must be a list")));
                };
                for ef in list {
                    nd.start_effects.push(parse_effect(ef)?);
                }
            }
            if let Some(outs) = n.get("outcomes").filter(|x| **x != Value::Null) {
                let Some(list) = outs.as_list() else {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: outcomes must be a list")));
                };
                for o in list {
                    reject_unknown_keys(&format!("{where_n} outcome"), o, &["id", "when", "order", "effects"], &[])?;
                    let oid = nexus::message::req_str(o, "id")?;
                    let when = match o.get("when").filter(|x| **x != Value::Null) {
                        Some(w) => parse_cond(w)?,
                        None => CondExpr::Lit(TriBool::True),
                    };
                    let order = match o.get("order") {
                        None | Some(Value::Null) => None,
                        Some(Value::Int(n)) => Some(*n),
                        Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_n} outcome {oid}: order must be an integer"))),
                    };
                    let mut effects = Vec::new();
                    if let Some(efs) = o.get("effects").filter(|x| **x != Value::Null) {
                        let Some(elist) = efs.as_list() else {
                            return Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_n} outcome {oid}: effects must be a list")));
                        };
                        for ef in elist {
                            effects.push(parse_effect(ef)?);
                        }
                    }
                    nd.outcomes.push(OutcomeDef { id: oid, when, order, effects });
                }
            }
            if let Some(vis) = n.get("visibility_policy").filter(|x| **x != Value::Null) {
                nd.visibility_policy = vis
                    .as_str()
                    .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: visibility_policy must be a string")))?
                    .into();
            }
            parse_timeout(&mut nd, n)?;
            if let Some(p) = n.get("failure_policy").filter(|p| **p != Value::Null) {
                nd.failure_policy = parse_failure_policy(&nid, p)?;
            }
            if let Some(sp) = n.get("suspension_policy").filter(|x| **x != Value::Null) {
                let s = sp.as_str().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("{where_n}: suspension_policy must be a string")))?;
                nd.suspension_policy = Some(parse_suspension_policy(&where_n, s)?);
            }
            if let Some(ad) = n.get("alternate_disposition").filter(|x| **x != Value::Null) {
                nd.alternate_disposition = Some(parse_scripted_alternate(&where_n, ad)?);
            }
            if let Some(lp) = n.get("late_result_policy").filter(|x| **x != Value::Null) {
                nd.late_result_policy = Some(parse_late_result_policy(&where_n, lp)?);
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
            reject_unknown_keys(
                &format!("edge {eid}"),
                e,
                &["id", "source", "target", "kind", "source_outcome", "token", "urgency_delta", "status", "instance_scope", "binding_correlation"],
                &[],
            )?;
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
            let obligation_status = match e.get("status") {
                None | Some(Value::Null) => None,
                Some(Value::Str(st)) => match ObligationStatus::parse(st).filter(|s| s.is_terminal()) {
                    Some(s) => Some(s),
                    None => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("edge {eid}: status {st:?} is not a terminal obligation status"))),
                },
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("edge {eid}: status must be a string"))),
            };
            let source_outcome = match e.get("source_outcome") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("edge {eid}: source_outcome must be a string"))),
            };
            let token = match e.get("token") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("edge {eid}: token must be a string"))),
            };
            let urgency_delta = match e.get("urgency_delta") {
                None | Some(Value::Null) => 0,
                Some(Value::Int(n)) => *n,
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("edge {eid}: urgency_delta must be an integer"))),
            };
            let instance_scope = match e.get("instance_scope") {
                None | Some(Value::Null) => EdgeScope::Instance,
                Some(Value::Str(s)) if s == "instance" => EdgeScope::Instance,
                Some(Value::Str(s)) if s == "graph" => EdgeScope::Graph,
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("edge {eid}: instance_scope must be \"instance\" or \"graph\", not {other:?}"))),
            };
            let correlation = parse_correlation(&eid, e.get("binding_correlation"))?;
            g.add_edge(EdgeDef {
                id: eid,
                source_node: src,
                target_node: dst,
                source_outcome,
                kind,
                instance_scope,
                correlation,
                token,
                urgency_delta,
                obligation_status,
            });
        }
    }
    if let Some(cons) = v.get("constraints").and_then(Value::as_list) {
        for c in cons {
            let cid = nexus::message::req_str(c, "id")?;
            reject_unknown_keys(
                &format!("constraint {cid}"),
                c,
                &[
                    "id",
                    "scope",
                    "evaluation_phase",
                    "severity",
                    "target_node",
                    "target_arc",
                    "condition",
                    "hard",
                    "soft_penalty",
                    "reason_code",
                    "expiry",
                    "expires_at_tick",
                ],
                &[],
            )?;
            let target_node = match c.get("target_node") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: target_node must be a string"))),
            };
            let target_arc = match c.get("target_arc") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: target_arc must be a string"))),
            };
            let scope = match c.get("scope") {
                None | Some(Value::Null) => {
                    if target_node.is_some() {
                        ConstraintScope::Node
                    } else if target_arc.is_some() {
                        ConstraintScope::Arc
                    } else {
                        ConstraintScope::Instance
                    }
                }
                Some(Value::Str(s)) => match s.as_str() {
                    "node" => ConstraintScope::Node,
                    "arc" => ConstraintScope::Arc,
                    "instance" => ConstraintScope::Instance,
                    "domain" | "shared" => ConstraintScope::Domain,
                    other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: unknown scope {other:?}"))),
                },
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: scope must be a string"))),
            };
            let evaluation_phase = match c.get("evaluation_phase") {
                None | Some(Value::Null) => ConstraintPhase::Candidate,
                Some(Value::Str(s)) => match s.as_str() {
                    "candidate" => ConstraintPhase::Candidate,
                    "selection" => ConstraintPhase::Selection,
                    "request" => ConstraintPhase::Request,
                    "outcome" => ConstraintPhase::Outcome,
                    "completion" => ConstraintPhase::Completion,
                    other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: unknown evaluation_phase {other:?}"))),
                },
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: evaluation_phase must be a string"))),
            };
            let hard_opt = match c.get("hard") {
                None | Some(Value::Null) => None,
                Some(Value::Bool(b)) => Some(*b),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: hard must be a boolean"))),
            };
            let severity = match c.get("severity") {
                None | Some(Value::Null) => if hard_opt.unwrap_or(true) { ConstraintSeverity::Hard } else { ConstraintSeverity::Soft },
                Some(Value::Str(s)) => match s.as_str() {
                    "hard" => ConstraintSeverity::Hard,
                    "soft" => ConstraintSeverity::Soft,
                    "informational" | "info" => ConstraintSeverity::Informational,
                    other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: unknown severity {other:?}"))),
                },
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: severity must be a string"))),
            };
            let hard = severity == ConstraintSeverity::Hard;
            let soft_penalty = match c.get("soft_penalty") {
                None | Some(Value::Null) => 0,
                Some(Value::Int(n)) => *n,
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: soft_penalty must be an integer"))),
            };
            let reason_code = match c.get("reason_code") {
                None | Some(Value::Null) => "CONSTRAINT_BLOCKED".into(),
                Some(Value::Str(s)) => s.to_string(),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: reason_code must be a string"))),
            };
            let expires_at_tick = match c.get("expires_at_tick").or_else(|| c.get("expiry")) {
                None | Some(Value::Null) => None,
                Some(Value::Int(n)) if *n >= 0 => Some(*n),
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("constraint {cid}: expiry must be a non-negative integer, got {other:?}"))),
            };
            g.add_constraint(ConstraintDef {
                id: cid,
                scope,
                evaluation_phase,
                severity,
                target_node,
                target_arc,
                condition: match c.get("condition").filter(|x| **x != Value::Null) {
                    Some(x) => parse_cond(x)?,
                    None => CondExpr::Lit(TriBool::True),
                },
                hard,
                soft_penalty,
                reason_code,
                expires_at_tick,
            });
        }
    }
    if let Some(obs) = v.get("obligations").and_then(Value::as_list) {
        for o in obs {
            let oid = nexus::message::req_str(o, "id")?;
            reject_unknown_keys(
                &format!("obligation {oid}"),
                o,
                &[
                    "id",
                    "open_on",
                    "permitted_dispositions",
                    "disposition_states",
                    "deadline_ticks",
                    "escalation",
                    "closure_required",
                    "deadline_disposition",
                    "priority",
                    "resolution_conditions",
                ],
                &[],
            )?;
            let mut esc = Vec::new();
            if let Some(es) = o.get("escalation").filter(|x| **x != Value::Null) {
                let Some(list) = es.as_list() else {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: escalation must be a list")));
                };
                for step in list {
                    reject_unknown_keys(
                        &format!("obligation {oid} escalation"),
                        step,
                        &["id", "after_ticks", "urgency_delta", "target_node", "activate_gate"],
                        &[],
                    )?;
                    esc.push(EscalationStep {
                        id: nexus::message::req_str(step, "id")?,
                        after_ticks: nexus::message::req_int(step, "after_ticks")?,
                        urgency_delta: match step.get("urgency_delta") {
                            None | Some(Value::Null) => 0,
                            Some(Value::Int(n)) => *n,
                            Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: escalation urgency_delta must be an integer"))),
                        },
                        target_node: match step.get("target_node") {
                            None | Some(Value::Null) => None,
                            Some(Value::Str(s)) => Some(s.to_string()),
                            Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: escalation target_node must be a string"))),
                        },
                        activate_gate: match step.get("activate_gate") {
                            None | Some(Value::Null) => None,
                            Some(Value::Str(s)) => Some(s.to_string()),
                            Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: escalation activate_gate must be a string"))),
                        },
                    });
                }
            }
            if let Some(d) = o.get("deadline_disposition").filter(|d| **d != Value::Null) {
                if d.as_map().is_none() {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: deadline_disposition must be an object with a disposition and a status")));
                }
                reject_unknown_keys(&format!("obligation {oid} deadline_disposition"), d, &["disposition", "status"], &[])?;
                let status = match nexus::message::req_str(d, "status")?.as_str() {
                    "fulfilled" => ObligationStatus::Fulfilled,
                    "broken" => ObligationStatus::Broken,
                    "waived" => ObligationStatus::Waived,
                    "invalidated" => ObligationStatus::Invalidated,
                    other => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: a deadline disposition ends the obligation; {other:?} is not a terminal obligation status"))),
                };
                g.deadline_dispositions.insert(oid.clone(), crate::schema::DeadlineDisposition { disposition: nexus::message::req_str(d, "disposition")?, status });
            }
            match o.get("priority") {
                None | Some(Value::Null) => {}
                Some(Value::Int(p)) => {
                    g.obligation_priorities.insert(oid.clone(), *p);
                }
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation priority must be an integer, not {other:?}"))),
            }
            let deadline_ticks = match o.get("deadline_ticks") {
                None | Some(Value::Null) => 20,
                Some(Value::Int(n)) if *n >= 0 => *n,
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: deadline_ticks must be >= 0, got {other:?}"))),
            };
            let closure_required = match o.get("closure_required") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: closure_required must be a boolean"))),
            };
            if let Some(ds) = o.get("disposition_states").filter(|x| **x != Value::Null) {
                let Some(m) = ds.as_map() else {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: disposition_states must be a map of disposition -> terminal status")));
                };
                let mut map = BTreeMap::new();
                for (disp, st_val) in m {
                    let st_str = st_val.as_str().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: disposition_states[{disp:?}] must be a string")))?;
                    let st = ObligationStatus::parse(st_str).filter(|s| s.is_terminal()).ok_or_else(|| {
                        NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: disposition_states[{disp:?}] must be a terminal obligation status, not {st_str:?}"))
                    })?;
                    map.insert(disp.to_string(), st);
                }
                g.obligation_disposition_states.insert(oid.clone(), map);
            }
            if let Some(rcs) = o.get("resolution_conditions").filter(|x| **x != Value::Null) {
                let Some(list) = rcs.as_list() else {
                    return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: resolution_conditions must be a list")));
                };
                let mut parsed = Vec::new();
                for rc in list {
                    reject_unknown_keys(&format!("obligation {oid} resolution_condition"), rc, &["disposition", "status", "when"], &[])?;
                    let disp = nexus::message::req_str(rc, "disposition")?;
                    let st_str = nexus::message::req_str(rc, "status")?;
                    let st = ObligationStatus::parse(&st_str).filter(|s| s.is_terminal()).ok_or_else(|| {
                        NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: resolution_condition status {st_str:?} is not a terminal obligation status"))
                    })?;
                    let when = match rc.get("when").filter(|x| **x != Value::Null) {
                        Some(w) => parse_cond(w)?,
                        None => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("obligation {oid}: resolution_condition requires \"when\""))),
                    };
                    parsed.push(ObligationResolutionCondition { disposition: disp, status: st, when });
                }
                g.obligation_resolution_conditions.insert(oid.clone(), parsed);
            }
            g.add_obligation(ObligationDef {
                id: oid.clone(),
                open_on: nexus::message::req_str(o, "open_on")?,
                permitted_dispositions: str_list(&format!("obligation {oid}"), o, "permitted_dispositions")?,
                deadline_ticks,
                escalation: esc,
                closure_required,
            });
        }
    }
    if let Some(ogs) = v.get("outcome_groups").and_then(Value::as_list) {
        for og in ogs {
            let ogid = nexus::message::req_str(og, "id")?;
            reject_unknown_keys(
                &format!("outcome_group {ogid}"),
                og,
                &["id", "min_count", "max_count", "members", "resolution_scope", "deadline_ticks", "evaluation_boundary", "fallback"],
                &[],
            )?;
            let members = match og.get("members") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::List(l)) => l
                    .iter()
                    .map(|m| {
                        reject_unknown_keys(&format!("outcome_group {ogid} member"), m, &["node", "outcome"], &[])?;
                        Ok((nexus::message::req_str(m, "node")?, nexus::message::req_str(m, "outcome")?))
                    })
                    .collect::<Result<Vec<_>>>()?,
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("outcome_group {ogid}: members must be a list"))),
            };
            let min_count = match og.get("min_count") {
                None | Some(Value::Null) => 1usize,
                Some(Value::Int(n)) if *n >= 0 => *n as usize,
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("outcome_group {ogid}: min_count must be >= 0"))),
            };
            let max_count = match og.get("max_count") {
                None | Some(Value::Null) => 1usize,
                Some(Value::Int(n)) if *n >= 0 => *n as usize,
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("outcome_group {ogid}: max_count must be >= 0"))),
            };
            let resolution_scope = match og.get("resolution_scope") {
                None | Some(Value::Null) => ResolutionScope::Instance,
                Some(Value::Str(s)) if s == "instance" => ResolutionScope::Instance,
                Some(Value::Str(s)) if s == "arc" => ResolutionScope::Arc,
                Some(Value::Str(s)) if s == "graph" => ResolutionScope::Graph,
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("outcome_group {ogid}: resolution_scope must be \"instance\", \"arc\" or \"graph\", not {other:?}"))),
            };
            let deadline_ticks = match og.get("deadline_ticks").or_else(|| og.get("evaluation_boundary")) {
                None | Some(Value::Null) => None,
                Some(Value::Int(n)) if *n >= 0 => Some(*n),
                Some(other) => return Err(NexusError::new(ErrorCode::InvalidSchema, format!("outcome_group {ogid}: deadline_ticks must be >= 0, got {other:?}"))),
            };
            let fallback = match og.get("fallback") {
                None | Some(Value::Null) => MilestoneFallback::Record,
                Some(f) => parse_milestone_fallback(&format!("outcome_group {ogid} fallback"), f)?,
            };
            g.outcome_groups.push(OutcomeGroupDef {
                id: ogid,
                min_count,
                max_count,
                member_outcomes: members,
                resolution_scope,
                deadline_ticks,
                fallback,
            });
        }
    }
    Ok(g)
}

fn parse_milestone_fallback(where_at: &str, v: &Value) -> Result<MilestoneFallback> {
    match v {
        Value::Str(s) if s == "record" => Ok(MilestoneFallback::Record),
        Value::Str(s) if s == "fail" => Ok(MilestoneFallback::Fail),
        f @ Value::Map(_) => {
            reject_unknown_keys(where_at, f, &["set_gate"], &[])?;
            match f.get("set_gate") {
                Some(Value::Str(gate)) if !gate.is_empty() => Ok(MilestoneFallback::SetGate { gate_id: gate.to_string() }),
                _ => Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_at}: fallback map must be {{\"set_gate\": <gate id>}}"))),
            }
        }
        other => Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_at}: must be \"record\", \"fail\" or {{\"set_gate\": id}}, not {other:?}"))),
    }
}

fn parse_scripted_alternate(where_at: &str, v: &Value) -> Result<ScriptedAlternate> {
    match v {
        Value::Str(s) if s == "fail" => Ok(ScriptedAlternate::Fail),
        m @ Value::Map(_) => {
            reject_unknown_keys(&format!("{where_at} alternate_disposition"), m, &["outcome", "set_gate"], &[])?;
            match (m.get("outcome"), m.get("set_gate")) {
                (Some(Value::Str(out)), None) if !out.is_empty() => Ok(ScriptedAlternate::Outcome { outcome: out.to_string() }),
                (None, Some(Value::Str(gate))) if !gate.is_empty() => Ok(ScriptedAlternate::SetGate { gate_id: gate.to_string() }),
                _ => Err(NexusError::new(
                    ErrorCode::InvalidSchema,
                    format!("{where_at}: alternate_disposition must be \"fail\", {{\"outcome\": id}}, or {{\"set_gate\": id}}"),
                )),
            }
        }
        other => Err(NexusError::new(
            ErrorCode::InvalidSchema,
            format!("{where_at}: alternate_disposition must be \"fail\", {{\"outcome\": id}}, or {{\"set_gate\": id}}, not {other:?}"),
        )),
    }
}

/// An edge's binding correlation (spec 10): the name of a rule (`"any"`, `"latest"`, `"same_binding_key"`), or a map
/// `{"kind": "same_binding_key", "roles": [..]}` or `{"kind": "occurrence", "ordinal": n}`. Absent is not a rule.
fn parse_correlation(eid: &str, v: Option<&Value>) -> Result<Option<BindingCorrelation>> {
    let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, format!("edge {eid}: binding_correlation {m}"));
    let by_name = |name: &str, m: Option<&Value>| -> Result<BindingCorrelation> {
        let allowed: &[&str] = match name {
            "any" | "latest" => &["kind"],
            "same_binding_key" => &["kind", "roles"],
            "occurrence" => &["kind", "ordinal"],
            other => return Err(bad(format!("kind {other:?} is not one of any, latest, same_binding_key, occurrence"))),
        };
        if let Some(m) = m {
            reject_unknown_keys(&format!("edge {eid} binding_correlation"), m, allowed, &[])?;
        }
        Ok(match name {
            "any" => BindingCorrelation::Any,
            "latest" => BindingCorrelation::Latest,
            "same_binding_key" => BindingCorrelation::SameBindingKey { roles: m.map_or(Ok(Vec::new()), |m| str_list(&format!("edge {eid} binding_correlation"), m, "roles"))? },
            _ => match m.and_then(|m| m.get("ordinal")) {
                Some(Value::Int(n)) if *n >= 1 && *n <= i64::from(u32::MAX) => BindingCorrelation::Occurrence { ordinal: *n as u32 },
                other => return Err(bad(format!("occurrence needs an integer ordinal of at least 1, not {other:?}"))),
            },
        })
    };
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Str(name)) if name == "occurrence" => Err(bad("occurrence needs an ordinal: use {\"kind\": \"occurrence\", \"ordinal\": n}".into())),
        Some(Value::Str(name)) => by_name(name, None).map(Some),
        Some(m @ Value::Map(_)) => match m.get("kind") {
            Some(Value::Str(name)) => by_name(name, Some(m)).map(Some),
            _ => Err(bad("needs a \"kind\"".into())),
        },
        Some(other) => Err(bad(format!("must be a rule name or a map, not {other:?}"))),
    }
}

fn parse_timeout(nd: &mut NodeDef, n: &Value) -> Result<()> {
    let bad = |m: &str| NexusError::new(ErrorCode::InvalidSchema, format!("node {}: {m}", nd.id));
    let text = |key: &str| -> Result<Option<String>> {
        match n.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Str(s)) => Ok(Some(s.to_string())),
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

fn parse_invalidation(nid: &str, v: &Value) -> Result<InvalidationRule> {
    let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: invalidation {m}"));
    reject_unknown_keys(&format!("node {nid} invalidation"), v, &["when", "states"], &[])?;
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

fn parse_role(r: &Value) -> Result<RoleDef> {
    let rid = nexus::message::req_str(r, "id")?;
    let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, format!("role {rid}: {m}"));
    reject_unknown_keys(
        &format!("role {rid}"),
        r,
        &[
            "id",
            "entity_type",
            "mode",
            "entity",
            "context_key",
            "from_node",
            "from_role",
            "min_cardinality",
            "max_cardinality",
            "binding_scope",
            "distinct_from",
            "require_available",
            "required_fact",
            "replacement_allowed",
            "hold",
        ],
        &["selection_predicate", "ranking_expression"],
    )?;
    let etype = match r.get("entity_type") {
        None | Some(Value::Null) => "individual",
        Some(Value::Str(s)) => s.as_str(),
        Some(_) => return Err(bad("entity_type must be a string".into())),
    };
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
    rd.distinct_from = str_list(&format!("role {rid}"), r, "distinct_from")?;
    rd.required_fact = match r.get("required_fact") {
        None | Some(Value::Null) => None,
        Some(Value::Str(fact)) => Some(fact.to_string()),
        Some(_) => return Err(bad("required_fact must be a string".into())),
    };
    if let Some(h) = r.get("hold").filter(|h| **h != Value::Null) {
        reject_unknown_keys(&format!("role {rid} hold"), h, &["refuses", "reason"], &[])?;
        let refuses = str_list(&format!("role {rid} hold"), h, "refuses")?;
        if refuses.is_empty() {
            return Err(bad("a hold must refuse at least one operation".into()));
        }
        let reason = match h.get("reason") {
            None | Some(Value::Null) => String::new(),
            Some(Value::Str(s)) => s.to_string(),
            Some(_) => return Err(bad("hold.reason must be a string".into())),
        };
        rd.hold = Some(crate::schema::RoleHold { refuses, reason });
    }
    Ok(rd)
}

pub fn parse_cond(v: &Value) -> Result<CondExpr> {
    let op = nexus::message::req_str(v, "op")?;
    match op.as_str() {
        "lit" => {
            reject_unknown_keys("cond lit", v, &["op", "value"], &[])?;
            match v.get("value").and_then(Value::as_str) {
                Some("true") => Ok(CondExpr::Lit(TriBool::True)),
                Some("false") => Ok(CondExpr::Lit(TriBool::False)),
                Some("unknown") => Ok(CondExpr::Lit(TriBool::Unknown)),
                _ => Err(NexusError::new(ErrorCode::InvalidSchema, "lit.value must be true|false|unknown")),
            }
        }
        "all" => {
            reject_unknown_keys("cond all", v, &["op", "args"], &[])?;
            let args = v.get("args").and_then(Value::as_list).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "all.args must be list"))?;
            Ok(CondExpr::All(args.iter().map(parse_cond).collect::<Result<_>>()?))
        }
        "any" => {
            reject_unknown_keys("cond any", v, &["op", "args"], &[])?;
            let args = v.get("args").and_then(Value::as_list).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "any.args must be list"))?;
            Ok(CondExpr::Any(args.iter().map(parse_cond).collect::<Result<_>>()?))
        }
        "not" => {
            reject_unknown_keys("cond not", v, &["op", "arg"], &[])?;
            Ok(CondExpr::Not(Box::new(parse_cond(nexus::message::req(v, "arg")?)?)))
        }
        "available" => {
            reject_unknown_keys("cond available", v, &["op", "role"], &[])?;
            Ok(CondExpr::EntityAvailable { role: nexus::message::req_str(v, "role")? })
        }
        "knows" => {
            reject_unknown_keys("cond knows", v, &["op", "observer", "fact"], &[])?;
            Ok(CondExpr::ObserverKnows { observer_role: nexus::message::req_str(v, "observer")?, fact_id: nexus::message::req_str(v, "fact")? })
        }
        "relationship_at_least" => {
            reject_unknown_keys("cond relationship_at_least", v, &["op", "source", "target", "dimension", "value"], &[])?;
            Ok(CondExpr::RelationshipAtLeast {
                source_role: nexus::message::req_str(v, "source")?,
                target_role: nexus::message::req_str(v, "target")?,
                dimension: nexus::message::req_str(v, "dimension")?,
                min_value: nexus::message::req_int(v, "value")?,
            })
        }
        "fact_equals" => {
            reject_unknown_keys("cond fact_equals", v, &["op", "key", "value"], &[])?;
            Ok(CondExpr::WorldFactEquals { key: nexus::message::req_str(v, "key")?, value: nexus::message::req(v, "value")?.clone() })
        }
        "event_occurred" => {
            if let Some(part) = ["scope", "role", "role_id", "payload_equals"].into_iter().find(|k| v.get(k).is_some()) {
                return Err(NexusError::new(ErrorCode::InvalidSchema, format!("event_occurred takes no {part}: a condition on an event's context or payload is event_matched")));
            }
            reject_unknown_keys("cond event_occurred", v, &["op", "event_type"], &[])?;
            Ok(CondExpr::EventOccurred { event_type: nexus::message::req_str(v, "event_type")? })
        }
        "event_matched" => parse_event_matched(v, nexus::message::req_str(v, "event_type")?),
        "event_within" => {
            reject_unknown_keys("cond event_within", v, &["op", "event_type", "ticks"], &[])?;
            Ok(CondExpr::EventWithin { event_type: nexus::message::req_str(v, "event_type")?, ticks: nexus::message::req_int(v, "ticks")? })
        }
        "attr_equals" => {
            reject_unknown_keys("cond attr_equals", v, &["op", "role", "key", "value"], &[])?;
            Ok(CondExpr::EntityAttrEquals { role: nexus::message::req_str(v, "role")?, key: nexus::message::req_str(v, "key")?, value: nexus::message::req(v, "value")?.clone() })
        }
        "outcome_is" => {
            reject_unknown_keys("cond outcome_is", v, &["op", "node", "outcome"], &[])?;
            Ok(CondExpr::NodeOutcomeIs { node_id: nexus::message::req_str(v, "node")?, outcome_id: nexus::message::req_str(v, "outcome")? })
        }
        "obligation_is" => {
            reject_unknown_keys("cond obligation_is", v, &["op", "obligation", "status"], &[])?;
            Ok(CondExpr::ObligationIs { obligation_def_id: nexus::message::req_str(v, "obligation")?, status: obligation_status(v)? })
        }
        "latest_obligation_is" => {
            reject_unknown_keys("cond latest_obligation_is", v, &["op", "obligation", "status"], &[])?;
            Ok(CondExpr::LatestObligationIs { obligation_def_id: nexus::message::req_str(v, "obligation")?, status: obligation_status(v)? })
        }
        "gate_active" => {
            reject_unknown_keys("cond gate_active", v, &["op", "gate_id"], &[])?;
            Ok(CondExpr::GateActive { gate_id: nexus::message::req_str(v, "gate_id")? })
        }
        "has_assertion" => {
            reject_unknown_keys("cond has_assertion", v, &["op", "proposition"], &[])?;
            Ok(CondExpr::HasAssertion { proposition: nexus::message::req_str(v, "proposition")? })
        }
        "disclosed" => {
            reject_unknown_keys("cond disclosed", v, &["op", "audience", "content"], &[])?;
            Ok(CondExpr::AudienceDisclosed { audience_id: nexus::message::req_str(v, "audience")?, content_ref: nexus::message::req_str(v, "content")? })
        }
        "tick_at_least" => {
            reject_unknown_keys("cond tick_at_least", v, &["op", "tick"], &[])?;
            Ok(CondExpr::TickAtLeast(nexus::message::req_int(v, "tick")?))
        }
        "all_obligations_disposed" => {
            reject_unknown_keys("cond all_obligations_disposed", v, &["op"], &[])?;
            Ok(CondExpr::AllObligationsDisposed)
        }
        "request_result_is" => {
            reject_unknown_keys("cond request_result_is", v, &["op", "value"], &[])?;
            Ok(CondExpr::RequestResultIs { expected: nexus::message::req_str(v, "value")? })
        }
        other => Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown condition op {other:?}"))),
    }
}

fn parse_event_matched(v: &Value, event_type: String) -> Result<CondExpr> {
    let bad = |m: String| NexusError::new(ErrorCode::InvalidSchema, format!("event_matched on {event_type}: {m}"));
    if v.get("role_id").is_some() {
        return Err(bad("the role is named by \"role\"".into()));
    }
    reject_unknown_keys(&format!("cond event_matched({event_type})"), v, &["op", "event_type", "scope", "role", "payload_equals", "consume"], &[])?;
    let role_id = match v.get("role") {
        None | Some(Value::Null) => None,
        Some(Value::Str(role)) => Some(role.to_string()),
        Some(_) => return Err(bad("role must be a role id".into())),
    };
    let scope = match v.get("scope") {
        None | Some(Value::Null) => EventScope::Global,
        Some(Value::Str(s)) => match s.as_str() {
            "global" => EventScope::Global,
            "instance" => EventScope::Instance,
            "role" => EventScope::Role,
            other => return Err(bad(format!("unknown scope {other:?}"))),
        },
        Some(_) => return Err(bad("scope must be a string".into())),
    };
    if (scope == EventScope::Role) != role_id.is_some() {
        return Err(bad("the role scope names its role, and no other scope names one".into()));
    }
    let payload_equals = match v.get("payload_equals") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Map(m)) => m.clone().into_inner(),
        Some(_) => return Err(bad("payload_equals must be an object of field and value".into())),
    };
    let consume = match v.get("consume") {
        None | Some(Value::Null) => None,
        Some(Value::Str(c)) => Some(c.to_string()),
        Some(_) => return Err(bad("consume names the consumption scope, a string".into())),
    };
    Ok(CondExpr::EventMatched { event_type, scope, role_id, payload_equals, consume })
}

fn obligation_status(v: &Value) -> Result<ObligationStatus> {
    let s = match v.get("status") {
        None | Some(Value::Null) => "open",
        Some(Value::Str(st)) => st.as_str(),
        Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "obligation status must be a string")),
    };
    ObligationStatus::parse(s).ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("unknown obligation status {s:?}")))
}

fn parse_effect(v: &Value) -> Result<NarrativeEffect> {
    let ty = nexus::message::req_str(v, "type")?;
    match ty.as_str() {
        "establish_assertion" => {
            reject_unknown_keys("effect establish_assertion", v, &["type", "proposition", "perspective", "kind", "supporting_refs"], &[])?;
            let proposition = nexus::message::req_str(v, "proposition")?;
            let perspective = match v.get("perspective") {
                None | Some(Value::Null) => "narrator".into(),
                Some(Value::Str(s)) => s.to_string(),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "establish_assertion perspective must be a string")),
            };
            let kind = match v.get("kind") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(AssertionKind::parse(s).ok_or_else(|| {
                    NexusError::new(ErrorCode::InvalidSchema, format!("establish_assertion kind {s:?} must be \"belief\" or \"verified_world_fact\""))
                })?),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "establish_assertion kind must be a string")),
            };
            let supporting_refs = str_list("effect establish_assertion", v, "supporting_refs")?;
            if kind.is_some() || !supporting_refs.is_empty() {
                Ok(NarrativeEffect::EstablishAssertionDetailed {
                    proposition,
                    perspective,
                    kind: kind.unwrap_or(AssertionKind::Belief),
                    supporting_refs,
                })
            } else {
                Ok(NarrativeEffect::EstablishAssertion { proposition, perspective })
            }
        }
        "open_obligation" => {
            reject_unknown_keys("effect open_obligation", v, &["type", "obligation"], &[])?;
            Ok(NarrativeEffect::OpenObligation { obligation_def_id: nexus::message::req_str(v, "obligation")? })
        }
        "dispose_obligation" => {
            reject_unknown_keys("effect dispose_obligation", v, &["type", "obligation", "disposition", "status"], &[])?;
            let terminal_status = match v.get("status") {
                None | Some(Value::Null) => ObligationStatus::Fulfilled,
                Some(Value::Str(st)) => match st.as_str() {
                    "fulfilled" => ObligationStatus::Fulfilled,
                    "broken" => ObligationStatus::Broken,
                    "waived" => ObligationStatus::Waived,
                    "invalidated" => ObligationStatus::Invalidated,
                    other => {
                        return Err(NexusError::new(
                            ErrorCode::InvalidSchema,
                            format!("dispose_obligation: invalid terminal obligation status {other:?}; expected fulfilled, broken, waived, or invalidated"),
                        ));
                    }
                },
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "dispose_obligation: status must be a string")),
            };
            Ok(NarrativeEffect::DisposeObligation {
                obligation_def_id: nexus::message::req_str(v, "obligation")?,
                disposition: nexus::message::req_str(v, "disposition")?,
                terminal_status,
            })
        }
        "request_world_action" => {
            reject_unknown_keys("effect request_world_action", v, &["type", "action", "actor", "parameters"], &[])?;
            Ok(NarrativeEffect::RequestWorldAction {
                action_type: nexus::message::req_str(v, "action")?,
                actor_role: match v.get("actor") {
                    None | Some(Value::Null) => None,
                    Some(Value::Str(s)) => Some(s.to_string()),
                    Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "request_world_action actor must be a string")),
                },
                parameters: v.get("parameters").cloned().unwrap_or(Value::Map(BTreeMap::new().into())),
            })
        }
        "request_disclosure" => {
            reject_unknown_keys(
                "effect request_disclosure",
                v,
                &["type", "audience", "content", "permitted_facts", "perspective", "parameters", "ack_schema"],
                &[],
            )?;
            let audience_id = nexus::message::req_str(v, "audience")?;
            let content_ref = nexus::message::req_str(v, "content")?;
            let parameters = v.get("parameters").cloned().unwrap_or(Value::Map(BTreeMap::new().into()));
            let permitted_facts = str_list("effect request_disclosure", v, "permitted_facts")?;
            let perspective = match v.get("perspective") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "request_disclosure perspective must be a string")),
            };
            let ack_schema = match v.get("ack_schema") {
                None | Some(Value::Null) => None,
                Some(m @ Value::Map(_)) => Some(m.clone()),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "request_disclosure ack_schema must be an object")),
            };
            if !permitted_facts.is_empty() || perspective.is_some() || ack_schema.is_some() {
                Ok(NarrativeEffect::RequestDisclosureDetailed {
                    audience_id,
                    content_ref,
                    permitted_facts,
                    perspective,
                    parameters,
                    ack_schema,
                })
            } else {
                Ok(NarrativeEffect::RequestDisclosure { audience_id, content_ref, parameters })
            }
        }
        "set_gate" => {
            reject_unknown_keys("effect set_gate", v, &["type", "gate"], &[])?;
            Ok(NarrativeEffect::SetGate { gate_id: nexus::message::req_str(v, "gate")? })
        }
        "clear_gate" => {
            reject_unknown_keys("effect clear_gate", v, &["type", "gate"], &[])?;
            Ok(NarrativeEffect::ClearGate { gate_id: nexus::message::req_str(v, "gate")? })
        }
        "supersede_assertion" => {
            reject_unknown_keys("effect supersede_assertion", v, &["type", "old", "new", "perspective", "kind", "supporting_refs"], &[])?;
            let old_proposition = nexus::message::req_str(v, "old")?;
            let new_proposition = nexus::message::req_str(v, "new")?;
            let perspective = match v.get("perspective") {
                None | Some(Value::Null) => "narrator".into(),
                Some(Value::Str(s)) => s.to_string(),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "supersede_assertion perspective must be a string")),
            };
            let kind = match v.get("kind") {
                None | Some(Value::Null) => None,
                Some(Value::Str(s)) => Some(AssertionKind::parse(s).ok_or_else(|| {
                    NexusError::new(ErrorCode::InvalidSchema, format!("supersede_assertion kind {s:?} must be \"belief\" or \"verified_world_fact\""))
                })?),
                Some(_) => return Err(NexusError::new(ErrorCode::InvalidSchema, "supersede_assertion kind must be a string")),
            };
            let supporting_refs = str_list("effect supersede_assertion", v, "supporting_refs")?;
            if kind.is_some() || !supporting_refs.is_empty() {
                Ok(NarrativeEffect::SupersedeAssertionDetailed {
                    old_proposition,
                    new_proposition,
                    perspective,
                    kind: kind.unwrap_or(AssertionKind::Belief),
                    supporting_refs,
                })
            } else {
                Ok(NarrativeEffect::SupersedeAssertion { old_proposition, new_proposition, perspective })
            }
        }
        "request_host_task" => {
            reject_unknown_keys("effect request_host_task", v, &["type", "task", "parameters"], &[])?;
            Ok(NarrativeEffect::RequestHostTask {
                task_type: nexus::message::req_str(v, "task")?,
                parameters: v.get("parameters").cloned().unwrap_or(Value::Map(BTreeMap::new().into())),
            })
        }
        "adjust_urgency" => {
            reject_unknown_keys("effect adjust_urgency", v, &["type", "node", "delta"], &[])?;
            Ok(NarrativeEffect::AdjustUrgency { node_id: nexus::message::req_str(v, "node")?, delta: nexus::message::req_int(v, "delta")? })
        }
        other => Err(NexusError::new(ErrorCode::InvalidSchema, format!("unknown narrative effect type {other:?}"))),
    }
}

fn parse_failure_policy(nid: &str, v: &Value) -> Result<FailurePolicy> {
    let bad = |what: String| Err(NexusError::new(ErrorCode::InvalidSchema, format!("node {nid}: failure_policy {what}")));
    let kind = match v {
        Value::Str(k) => k.to_string(),
        Value::Map(_) => match v.get("kind").and_then(Value::as_str) {
            Some(k) => k.to_string(),
            None => return bad("needs a kind".into()),
        },
        _ => return bad("is a kind or a map with a kind".into()),
    };
    if v.as_map().is_some() {
        let allowed: &[&str] = match kind.as_str() {
            "retry" => &["kind", "max_attempts"],
            "resolve" => &["kind", "outcome"],
            "substitute" => &["kind", "role", "max_substitutions"],
            _ => &["kind"],
        };
        reject_unknown_keys(&format!("node {nid} failure_policy"), v, allowed, &[])?;
    }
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
                Some(Value::Str(s)) => s.to_string(),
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

fn parse_late_result_policy(where_at: &str, v: &Value) -> Result<LateResultPolicy> {
    let bad = |what: String| Err(NexusError::new(ErrorCode::InvalidSchema, format!("{where_at}: late_result_policy {what}")));
    let kind = match v {
        Value::Str(k) => k.to_string(),
        Value::Map(_) => match v.get("kind").and_then(Value::as_str) {
            Some(k) => k.to_string(),
            None => return bad("needs a kind".into()),
        },
        _ => return bad("must be a kind string or a map with a kind".into()),
    };
    if v.as_map().is_some() {
        let allowed: &[&str] = match kind.as_str() {
            "set_gate" => &["kind", "gate", "gate_id"],
            "establish_assertion" => &["kind", "proposition", "perspective"],
            "compensate" => &["kind", "target_adapter", "action", "parameters"],
            _ => &["kind"],
        };
        reject_unknown_keys(&format!("{where_at} late_result_policy"), v, allowed, &[])?;
    }
    match kind.as_str() {
        "journal_only" => Ok(LateResultPolicy::JournalOnly),
        "set_gate" => match v.get("gate").or_else(|| v.get("gate_id")).and_then(Value::as_str) {
            Some(g) if !g.is_empty() => Ok(LateResultPolicy::SetGate { gate_id: g.into() }),
            _ => bad("set_gate needs a non-empty \"gate\"".into()),
        },
        "establish_assertion" => match v.get("proposition").and_then(Value::as_str) {
            Some(prop) if !prop.is_empty() => Ok(LateResultPolicy::EstablishAssertion {
                proposition: prop.into(),
                perspective: match v.get("perspective") {
                    None | Some(Value::Null) => "narrator".into(),
                    Some(Value::Str(s)) => s.to_string(),
                    Some(_) => return bad("establish_assertion perspective must be a string".into()),
                },
            }),
            _ => bad("establish_assertion needs a non-empty \"proposition\"".into()),
        },
        "compensate" => {
            let target_adapter = match v.get("target_adapter") {
                None | Some(Value::Null) => "world",
                Some(Value::Str(s)) => s.as_str(),
                Some(_) => return bad("compensate target_adapter must be a string".into()),
            };
            if !matches!(target_adapter, "world" | "host" | "disclosure") {
                return bad(format!("compensate target_adapter {target_adapter:?} must be world, host, or disclosure"));
            }
            let action_type = match v.get("action").and_then(Value::as_str) {
                Some(a) if !a.is_empty() => a.to_string(),
                _ => return bad("compensate needs a non-empty \"action\"".into()),
            };
            let parameters = v.get("parameters").cloned().unwrap_or_else(|| Value::Map(BTreeMap::new().into()));
            Ok(LateResultPolicy::Compensate { target_adapter: target_adapter.into(), action_type, parameters })
        }
        other => bad(format!("{other:?} is not journal_only, set_gate, establish_assertion, or compensate")),
    }
}
