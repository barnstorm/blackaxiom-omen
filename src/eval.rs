//! The scheduler's evaluation of one node of one instance, on rows (spec 15.2 steps 2 to 4).
//!
//! This is the path every waiting node takes each time something it depends on has changed. It reads the instance's
//! row and the compiled graph by number: a repeat count is a lookup by label, a dependency edge is a walk over the
//! instance's occurrence rows, an eligibility or a constraint is a compiled program. Text is made only for what
//! leaves the domain: a question to the world (the provider contract is text), a choice put to the decision point,
//! and the reason a node is left, which is kept as what it is made of and written when it changes.
//!
//! [`crate::domain::OmenDomain`] keeps the same procedure over the text records for an explanation of one node
//! (spec 24.1); a development build holds the two to the same verdict.

use crate::compiled::{CCorrelation, CEdge, CGraph, CNode, CRepeatScope, CRole, CRoleMode};
use crate::decision::{reason, source, DecisionAnswer, DecisionPoint, DecisionRequest, RejectedCandidate, RoleChoice};
use crate::domain::{DomainConfig, ScoreTerms, BINDING_SEARCH_LIMIT};
use crate::logic::TriBool;
use crate::names::Names;
use crate::program::{Bound, EvalCx, Program};
use crate::provider::{EntityTypeAnswer, WorldView};
use crate::routing::{Reason, EXCLUSION_RESERVED};
use crate::schema::{BindingScope, ConstraintPhase, ConstraintSeverity, EdgeScope};
use crate::state::{ObligationStatus, OccurrenceStatus};
use crate::table::{InstanceRow, OccurrenceRow, Rows};
use nexus::{Label, Tick};

/// What the scheduler finds for one node of one instance at a frontier.
pub(crate) enum Verdict {
    /// Eligible, with a valid provisional binding set (spec 4, "Candidate"), the terms of its score, the choices
    /// made for its roles and the exclusion keys an occurrence of it reserves.
    Candidate { terms: ScoreTerms, bindings: Bound, roles: Vec<RoleChoice>, keys: Vec<String> },
    /// Not a candidate, or one that cannot be selected now: why.
    Left(Reason),
}

/// What an evaluation reads beside the node and the instance.
pub(crate) struct Sched<'a> {
    pub cfg: &'a DomainConfig,
    pub tick: Tick,
    pub reservations: &'a crate::domain::Reservations,
    pub rows: Rows<'a>,
    pub world: &'a dyn WorldView,
}

fn wrong_entity_type(world: &dyn WorldView, role: &CRole, entity: &str) -> Option<String> {
    match world.entity_type_answer(entity, &role.entity_type) {
        EntityTypeAnswer::Of | EntityTypeAnswer::NotAnswered => None,
        EntityTypeAnswer::NotOf => Some(format!("is of the wrong entity type; the role takes {}", role.entity_type)),
        EntityTypeAnswer::CannotSay => Some(format!("is of an entity type the world cannot say; the role takes {}", role.entity_type)),
    }
}

fn joined(entities: &[Label], names: &Names) -> String {
    let mut text = String::new();
    for (i, e) in entities.iter().enumerate() {
        if i > 0 {
            text.push('+');
        }
        text.push_str(names.name(*e));
    }
    text
}

/// The repeat key of an occurrence of `node` bound as `bindings` (spec 12.1), as the record writes it.
pub(crate) fn repeat_key_text(node: &CNode, bindings: &Bound, names: &Names) -> String {
    let mut key = names.name(node.label).to_string();
    if let CRepeatScope::Binding(roles) = &node.repeat_scope {
        for role in roles {
            key.push('|');
            key.push_str(names.name(*role));
            key.push('=');
            key.push_str(&bindings.get(*role).map(|ents| joined(ents, names)).unwrap_or_default());
        }
    }
    key
}

impl Sched<'_> {
    fn run(&self, program: &Program, names: &Names, inst: &InstanceRow, bindings: &Bound) -> (TriBool, usize) {
        EvalCx { world: self.world, names, inst, bindings, request_status: None }.run(program)
    }

    /// Whether the node's repeat policy lets another occurrence start (spec 12.1), as far as it can be known: a
    /// limit per binding with no bindings yet is not decided.
    fn repeat_allows(&self, names: &Names, inst: &InstanceRow, node: &CNode, bindings: Option<&Bound>) -> bool {
        let key = match (&node.repeat_scope, bindings) {
            (CRepeatScope::Instance, _) => Some(node.label),
            (CRepeatScope::Binding(_), None) => return true,
            // A key nothing has been counted under has no label yet.
            (CRepeatScope::Binding(_), Some(bound)) => names.find(&repeat_key_text(node, bound, names)),
        };
        let Some(key) = key else { return node.max_count > 0 };
        let count = if node.count_on_select { inst.repeat_selected.get(key) } else { inst.repeat_terminal.get(key) }.copied().unwrap_or(0);
        if count >= node.max_count {
            return false;
        }
        let in_flight = inst.occurrences.iter().filter(|o| o.repeat_key == key && !o.status.is_terminal()).count() as u32;
        if in_flight >= node.max_count {
            return false;
        }
        if node.cooldown_ticks > 0 {
            if let Some(last) = inst.repeat_last_tick.get(key) {
                if self.tick - *last < node.cooldown_ticks {
                    return false;
                }
            }
        }
        true
    }

    /// Whether one of the occurrences of the edge's source that the edge reads for a target in `inst` bound as
    /// `bindings` passes `pred` (spec 10: instance scope and binding correlation). `None` when the rule is the
    /// binding key and the target's roles are not bound yet.
    fn any_source(&self, inst: &InstanceRow, e: &CEdge, bindings: Option<&Bound>, pred: impl Fn(&OccurrenceRow) -> bool) -> Option<bool> {
        let own = [inst];
        let others: Vec<&InstanceRow>;
        let scope: &[&InstanceRow] = match e.scope {
            EdgeScope::Instance => &own,
            EdgeScope::Graph => {
                others = self.rows.of_graph(inst.graph_row).collect();
                &others
            }
        };
        let sources = || scope.iter().flat_map(|i| i.occurrences.iter()).filter(|o| o.node == e.source);
        Some(match &e.correlation {
            CCorrelation::Any => sources().any(pred),
            CCorrelation::Latest => sources().filter(|o| o.has_outcome()).max_by_key(|o| (o.selected_tick, o.number)).map_or(false, pred),
            CCorrelation::SameBindingKey => {
                let bound = bindings?;
                sources().filter(|o| e.key_roles.iter().all(|r| o.bindings.get(*r) == bound.get(*r))).any(pred)
            }
            CCorrelation::Occurrence(ordinal) => {
                let mut all: Vec<&OccurrenceRow> = sources().collect();
                all.sort_by_key(|o| (o.selected_tick, o.number));
                all.get(*ordinal as usize - 1).map_or(false, |o| pred(o))
            }
        })
    }

    /// Whether the node's `requires` edges are satisfied and each of its activation gates is open (spec 10).
    fn requires_met(&self, graph: &CGraph, inst: &InstanceRow, node: &CNode, bindings: Option<&Bound>) -> bool {
        let outcome_matches = |e: &CEdge, o: &OccurrenceRow| e.source_outcome.is_none() || o.outcome == e.source_outcome;
        for at in &node.requires {
            let e = &graph.edges[*at as usize];
            if self.any_source(inst, e, bindings, |o| o.status == OccurrenceStatus::Resolved && outcome_matches(e, o)) == Some(false) {
                return false;
            }
        }
        // A gate is open when one of the edges into it has been achieved.
        for (i, at) in node.enables.iter().enumerate() {
            let gate = graph.edges[*at as usize].gate;
            if node.enables[..i].iter().any(|before| graph.edges[*before as usize].gate == gate) {
                continue;
            }
            let open = node.enables[i..].iter().map(|at| &graph.edges[*at as usize]).filter(|e| e.gate == gate).any(|e| self.any_source(inst, e, bindings, |o| o.has_outcome() && outcome_matches(e, o)) != Some(false));
            if !open {
                return false;
            }
        }
        true
    }

    /// The first `excludes` edge into the node whose source has achieved the outcome the edge names (spec 10).
    fn excluded_by(&self, graph: &CGraph, inst: &InstanceRow, node: &CNode, bindings: Option<&Bound>) -> Option<Label> {
        node.excluded_by
            .iter()
            .map(|at| &graph.edges[*at as usize])
            .find(|e| self.any_source(inst, e, bindings, |o| o.has_outcome() && (e.source_outcome.is_none() || o.outcome == e.source_outcome)) == Some(true))
            .map(|e| e.label)
    }

    /// Role resolution (spec 11.1, AT-10, AT-12): the bindings, and for each role that was a choice what was offered
    /// and what was taken; or why the node has no valid binding now.
    #[allow(clippy::too_many_arguments)]
    fn resolve_roles(&self, names: &mut Names, mut point: Option<&mut dyn DecisionPoint>, graph: &CGraph, inst: &InstanceRow, node: &CNode) -> Result<(Bound, Vec<RoleChoice>), Reason> {
        let world = self.world;
        let unavailable = |message: String| Reason::Text(format!("BINDING_UNAVAILABLE: {message}").into());
        let mut out = Bound::new();
        let mut choices: Vec<RoleChoice> = Vec::new();
        let mut checks = 0usize;
        for role in &node.roles {
            let role = *role;
            let Some(rdef) = graph.roles.get(role) else {
                return Err(unavailable(format!("unknown role {}", names.name(role))));
            };
            // Distinctness (spec 11.1 step 5) holds both ways: the entities of every role this one must differ
            // from, as bound for this node or, if not yet, within its declared scope.
            let mut forbidden: Vec<Label> = Vec::new();
            for (other, scope) in &rdef.distinct {
                match out.get(*other) {
                    Some(ents) => forbidden.extend(ents),
                    None => forbidden.extend(inst.scoped_binding(*scope, node.arc, *other).into_iter().flat_map(|b| b.entities.iter())),
                }
            }
            let role_name = |names: &Names| names.name(role).to_string();
            let check_one = |names: &Names, kind: &str, ent: Label| -> Result<(), Reason> {
                let text = names.name(ent);
                if rdef.require_available && world.entity_available(text) != Some(true) {
                    return Err(unavailable(format!("{kind} role {} entity {text} unavailable", role_name(names))));
                }
                if let Some(why) = wrong_entity_type(world, rdef, text) {
                    return Err(unavailable(format!("{kind} role {} entity {text} {why}", role_name(names))));
                }
                if let Some(fact) = &rdef.required_fact {
                    if world.observer_knows(text, fact) != Some(true) {
                        return Err(unavailable(format!("{}: {kind} role {} entity {text} does not know required fact {fact}", reason::REQUIRED_FACT_NOT_KNOWN, role_name(names))));
                    }
                }
                Ok(())
            };
            let not_forbidden = |names: &Names, ents: Vec<Label>| -> Result<Vec<Label>, Reason> {
                match ents.iter().find(|e| forbidden.contains(e)) {
                    Some(e) => Err(unavailable(format!("{}: role {} would bind {}, who fills a role it must be distinct from", reason::DISTINCT_FROM, role_name(names), names.name(*e)))),
                    None => Ok(ents),
                }
            };
            // A binding that still holds is kept within its scope (spec 11).
            if let Some(existing) = inst.scoped_binding(rdef.binding_scope, node.arc, role) {
                let ents = &existing.entities;
                let valid = !ents.is_empty()
                    && ents.len() >= rdef.min_cardinality
                    && ents.len() <= rdef.max_cardinality
                    && (!rdef.require_available || ents.iter().all(|e| world.entity_available(names.name(*e)) == Some(true)))
                    && ents.iter().all(|e| wrong_entity_type(world, rdef, names.name(*e)).is_none())
                    && rdef.required_fact.as_deref().map_or(true, |fact| ents.iter().all(|e| world.observer_knows(names.name(*e), fact) == Some(true)))
                    && ents.iter().all(|e| !forbidden.contains(e));
                if valid {
                    out.insert(role, ents.clone());
                    continue;
                }
                if !ents.is_empty() && !rdef.replacement_allowed {
                    return Err(unavailable(format!("role {} is bound to {} and forbids replacement; the binding no longer holds", role_name(names), joined(ents, names))));
                }
            }
            let one_place = |names: &Names, kind: &str| -> Result<(), Reason> {
                if rdef.min_cardinality > 1 || rdef.max_cardinality < 1 {
                    return Err(unavailable(format!("{kind} role {} cardinality {}..={} cannot bind one entity", role_name(names), rdef.min_cardinality, rdef.max_cardinality)));
                }
                Ok(())
            };
            let assigned = match &rdef.mode {
                CRoleMode::Fixed(ent) => {
                    one_place(names, "fixed")?;
                    check_one(names, "fixed", *ent)?;
                    not_forbidden(names, vec![*ent])?
                }
                CRoleMode::Context(key) => {
                    one_place(names, "context")?;
                    let Some(ent) = inst.context.get(*key).and_then(|cell| cell.as_label()) else {
                        return Err(unavailable(format!("missing context key {}", names.name(*key))));
                    };
                    check_one(names, "context", ent)?;
                    not_forbidden(names, vec![ent])?
                }
                CRoleMode::Inherited { from_node, role: src_role } => {
                    // The latest occurrence of the node: the one selected last (spec 10).
                    let prev = inst.occurrences.iter().filter(|o| o.node == *from_node).max_by_key(|o| (o.selected_tick, o.number)).and_then(|o| o.bindings.get(*src_role)).cloned();
                    let Some(prev) = prev else {
                        return Err(unavailable(format!("no prior binding for {}.{}", names.name(*from_node), names.name(*src_role))));
                    };
                    if prev.len() < rdef.min_cardinality || prev.len() > rdef.max_cardinality {
                        return Err(unavailable(format!("inherited role {} cardinality {}..={} rejects {} inherited entities", role_name(names), rdef.min_cardinality, rdef.max_cardinality, prev.len())));
                    }
                    if rdef.require_available {
                        if let Some(e) = prev.iter().find(|e| world.entity_available(names.name(**e)) != Some(true)) {
                            return Err(unavailable(format!("inherited role {} entity {} unavailable", role_name(names), names.name(*e))));
                        }
                    }
                    for e in &prev {
                        let text = names.name(*e);
                        if let Some(why) = wrong_entity_type(world, rdef, text) {
                            return Err(unavailable(format!("inherited role {} entity {text} {why}", role_name(names))));
                        }
                        if let Some(fact) = &rdef.required_fact {
                            if world.observer_knows(text, fact) != Some(true) {
                                return Err(unavailable(format!("{}: inherited role {} entity {text} does not know required fact {fact}", reason::REQUIRED_FACT_NOT_KNOWN, role_name(names))));
                            }
                        }
                    }
                    not_forbidden(names, prev)?
                }
                CRoleMode::Dynamic | CRoleMode::Collective => {
                    // A choice: the world is asked who there is, in text; whoever is taken becomes a label.
                    let mut cands = world.entities_of_type(&rdef.entity_type);
                    cands.sort();
                    let mut eligible: Vec<String> = Vec::new();
                    let mut rejected: Vec<RejectedCandidate> = Vec::new();
                    let mut search_cut = false;
                    for c in cands {
                        checks += 1;
                        if checks > self.cfg.max_binding_search {
                            search_cut = true;
                            break;
                        }
                        let mut turned_away = None;
                        if names.find(&c).map_or(false, |l| forbidden.contains(&l)) {
                            turned_away = Some(reason::DISTINCT_FROM);
                        } else if rdef.require_available {
                            turned_away = match world.entity_available(&c) {
                                Some(true) => None,
                                Some(false) => Some(reason::UNAVAILABLE),
                                None => Some(reason::AVAILABILITY_UNKNOWN),
                            };
                        }
                        if turned_away.is_none() {
                            if let Some(fact) = &rdef.required_fact {
                                if world.observer_knows(&c, fact) != Some(true) {
                                    turned_away = Some(reason::REQUIRED_FACT_NOT_KNOWN);
                                }
                            }
                        }
                        match turned_away {
                            Some(reason) => rejected.push(RejectedCandidate { entity_id: c, reason: reason.into() }),
                            None => eligible.push(c),
                        }
                    }
                    if search_cut && (!graph.allow_partial_binding_search || eligible.len() < rdef.min_cardinality) {
                        return Err(Reason::Code(BINDING_SEARCH_LIMIT));
                    }
                    // One entity for each place of the role, from those still eligible, in id order.
                    let mut chosen: Vec<String> = Vec::new();
                    let mut declined = false;
                    while chosen.len() < rdef.max_cardinality {
                        let mut remaining = eligible.iter().filter(|c| !chosen.contains(c));
                        let taken = match point.as_deref_mut() {
                            None => remaining.next().cloned(),
                            Some(p) => {
                                let remaining: Vec<String> = remaining.cloned().collect();
                                if remaining.is_empty() {
                                    break;
                                }
                                let request = DecisionRequest::FillRole {
                                    instance_id: names.text(inst.id),
                                    node_id: names.text(node.label),
                                    role_id: names.text(role),
                                    tick: world.tick(),
                                    candidates: remaining.clone(),
                                    rejected: rejected.clone(),
                                };
                                match p.decide(&request) {
                                    DecisionAnswer::Choose(i) => match remaining.get(i) {
                                        Some(c) => Some(c.clone()),
                                        None => {
                                            declined = true;
                                            None
                                        }
                                    },
                                    DecisionAnswer::Decline => {
                                        declined = true;
                                        None
                                    }
                                }
                            }
                        };
                        match taken {
                            Some(c) => chosen.push(c),
                            None => break,
                        }
                    }
                    if chosen.len() < rdef.min_cardinality {
                        if search_cut {
                            return Err(Reason::Code(BINDING_SEARCH_LIMIT));
                        }
                        let why = if declined { "the decision point declined" } else { "insufficient candidates" };
                        return Err(unavailable(format!("role {} left unfilled: {why}", role_name(names))));
                    }
                    let labels = chosen.iter().map(|c| names.intern(c)).collect();
                    choices.push(RoleChoice { role_id: names.text(role), candidates: eligible, rejected, chosen, source: if point.is_some() { source::HOST } else { source::FIXED_ORDER }.into() });
                    labels
                }
            };
            out.insert(role, assigned);
        }
        Ok((out, choices))
    }

    /// The exclusion keys an occurrence of the node reserves (spec 10, 15.2 step 6), as the reservations name them.
    pub fn exclusion_keys(&self, names: &Names, graph: &CGraph, inst: &InstanceRow, node: &CNode, bindings: &Bound) -> Vec<String> {
        let mut keys: Vec<String> = node.exclusion_keys.iter().map(|k| names.text(*k)).collect();
        for at in &node.exclusion_edges {
            let e = &graph.edges[*at as usize];
            let mut key = match e.scope {
                EdgeScope::Instance => format!("edge:{}:{}", names.name(inst.id), names.name(e.label)),
                EdgeScope::Graph => format!("edge:graph:{}:{}", names.name(graph.label), names.name(e.label)),
            };
            for role in &e.key_roles {
                key.push('|');
                key.push_str(names.name(*role));
                key.push('=');
                key.push_str(&bindings.get(*role).map(|ents| joined(ents, names)).unwrap_or_default());
            }
            keys.push(key);
        }
        keys
    }

    /// The terms of a candidate's score (spec 15.1): committed data only.
    fn score_terms(&self, inst: &InstanceRow, node: &CNode, soft_pen: i64) -> Result<ScoreTerms, String> {
        let policy = &self.cfg.score;
        let obligations: i64 = if node.disposes.is_empty() {
            0
        } else {
            inst.obligations.iter().filter(|o| o.status == ObligationStatus::Open && node.disposes.contains(o.def)).fold(0i64, |sum, o| sum.saturating_add(o.priority))
        };
        let age = inst.eligible_since.get(node.label).map_or(0, |since| (self.tick - since).clamp(0, policy.max_age_ticks));
        Ok(ScoreTerms {
            base_priority: policy.term("base_priority", node.priority, policy.base_priority_weight)?,
            urgency_adjustment: policy.term("urgency_adjustment", inst.urgency.get(node.label).copied().unwrap_or(0), policy.urgency_weight)?,
            obligation_adjustment: policy.term("obligation_adjustment", obligations, policy.obligation_weight)?,
            context_adjustment: policy.term("context_adjustment", soft_pen.saturating_neg(), policy.context_weight)?,
            age_adjustment: policy.term("age_adjustment", age, policy.age_weight)?,
            recurrence_penalty: policy.term("recurrence_penalty", i64::from(inst.node_selected.get(node.label).copied().unwrap_or(0)), policy.recurrence_weight)?,
            cost_penalty: policy.term("cost_penalty", node.cost, policy.cost_weight)?,
        })
    }

    /// One node of one running instance at the current frontier: a candidate with its score and provisional
    /// bindings, or the first reason it is not one. Adds the predicate leaves it read to `predicates`.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_node(&self, names: &mut Names, point: Option<&mut dyn DecisionPoint>, graph: &CGraph, inst: &InstanceRow, node: &CNode, predicates: &mut usize) -> Verdict {
        if !self.repeat_allows(names, inst, node, None) {
            return Verdict::Left(Reason::Code("REPEAT_EXHAUSTED"));
        }
        if !self.requires_met(graph, inst, node, None) {
            return Verdict::Left(Reason::Code("DEPENDENCY_BLOCKED"));
        }
        // A node a `suspends` edge holds a token on starts nothing (spec 10).
        if let Some(tokens) = inst.node_suspensions.get(node.label).filter(|t| !t.is_empty()) {
            return Verdict::Left(Reason::Suspended(tokens.iter().collect()));
        }
        if let Some(edge) = self.excluded_by(graph, inst, node, None) {
            return Verdict::Left(Reason::Excluded(edge));
        }
        let (bindings, roles) = match self.resolve_roles(names, point, graph, inst, node) {
            Ok(resolved) => resolved,
            Err(why) => return Verdict::Left(why),
        };
        // The edges that read the occurrences bound as this one is can be read now.
        if !self.requires_met(graph, inst, node, Some(&bindings)) {
            return Verdict::Left(Reason::Code("DEPENDENCY_BLOCKED"));
        }
        if let Some(edge) = self.excluded_by(graph, inst, node, Some(&bindings)) {
            return Verdict::Left(Reason::Excluded(edge));
        }
        if !self.repeat_allows(names, inst, node, Some(&bindings)) {
            return Verdict::Left(Reason::Code("REPEAT_EXHAUSTED"));
        }
        // Three-valued eligibility: only true authorizes selection (AT-03, AT-04, AT-05).
        let (value, leaves) = self.run(&node.eligibility, names, inst, &bindings);
        *predicates += leaves;
        if value != TriBool::True && !node.scripted_alternate {
            return Verdict::Left(Reason::Code(if value == TriBool::False { "ELIGIBILITY_FALSE" } else { "ELIGIBILITY_UNKNOWN" }));
        }
        let mut soft_pen = 0i64;
        for at in &node.constraints {
            let c = &graph.constraints[*at as usize];
            if !c.is_active_at(self.tick) {
                continue;
            }
            let (held, leaves) = self.run(&c.condition, names, inst, &bindings);
            *predicates += leaves;
            if held == TriBool::True {
                if c.hard {
                    return Verdict::Left(Reason::Text(c.reason_code.clone()));
                } else if c.severity == ConstraintSeverity::Soft {
                    soft_pen = soft_pen.saturating_add(c.soft_penalty);
                }
            }
        }
        // A declared key is known at load. Check ownership before spelling
        // out any binding-dependent edge keys for the candidate (AT-09).
        if node.exclusion_keys.iter().any(|&key| self.reservations.held(key)) {
            return Verdict::Left(Reason::Code(EXCLUSION_RESERVED));
        }
        let keys = if node.exclusion_keys.is_empty() && node.exclusion_edges.is_empty() { Vec::new() } else { self.exclusion_keys(names, graph, inst, node, &bindings) };
        if keys[node.exclusion_keys.len()..].iter().any(|k| self.reservations.contains_key(k)) {
            return Verdict::Left(Reason::Code(EXCLUSION_RESERVED));
        }
        match self.score_terms(inst, node, soft_pen) {
            Ok(terms) => Verdict::Candidate { terms, bindings, roles, keys },
            Err(why) => Verdict::Left(Reason::Text(why.into())),
        }
    }

    /// The hard candidate-phase constraints of the node's graph that hold for the node with no roles bound: two or
    /// more of them are a conflict of constraints (spec 14).
    pub fn held_conflicts(&self, names: &Names, graph: &CGraph, inst: &InstanceRow, node: &CNode) -> Vec<u16> {
        let none = Bound::new();
        node.constraints
            .iter()
            .copied()
            .filter(|at| {
                let c = &graph.constraints[*at as usize];
                c.hard && c.phase == ConstraintPhase::Candidate && c.is_active_at(self.tick) && self.run(&c.condition, names, inst, &none).0 == TriBool::True
            })
            .collect()
    }

    /// Whether `program` is true for the instance with `bindings`.
    pub fn holds(&self, names: &Names, program: &Program, inst: &InstanceRow, bindings: &Bound) -> bool {
        self.run(program, names, inst, bindings).0 == TriBool::True
    }
}

/// The binding scope a role has when its graph does not declare it.
#[allow(dead_code)]
pub(crate) const DEFAULT_SCOPE: BindingScope = BindingScope::Instance;
