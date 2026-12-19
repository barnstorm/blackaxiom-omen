//! Conditions compiled to instructions over an instance's row (spec 9.1, 9.2; 5.2 "definitions/ ... compiler").
//!
//! A condition is declared as a tree ([`CondExpr`]). When the content is loaded each tree is compiled once to a
//! [`Program`]: a flat list of instructions whose operands are labels and cells. Running one reads the instance's row
//! by number and asks the world its questions through the provider contract; it compares no names and walks no
//! tree. `all` and `any` stop at the operand that decides them, as the tree evaluator does, so a program reads the
//! same leaves in the same order and counts the same number of them (spec 28: "evaluated predicate count").
//!
//! The tree evaluator ([`crate::logic::evaluate_cond`]) stays what an explanation is made by (spec 24.1: "predicate
//! tree with truth values") and is the reference a program is held to in a development build.

use crate::logic::{CondExpr, EventScope, TriBool};
use crate::names::{LabelMap, Names};
use crate::provider::WorldView;
use crate::state::ObligationStatus;
use crate::table::{InstanceRow, MatchedRow};
use nexus::{Cell, Label, Text, Tick, Value};
use std::sync::Arc;

/// A candidate's or an occurrence's bindings: role -> the entities bound to it.
pub(crate) type Bound = LabelMap<Vec<Label>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Join {
    All,
    Any,
}

/// An `event_matched` leaf: the type, the context, the payload it asks for and the scope it consumes under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MatchOp {
    pub event: Label,
    pub scope: EventScope,
    /// [`Label::NONE`] when the leaf names no role.
    pub role: Label,
    /// The payload fields asked for, each as the cell a record of an event holds for it.
    pub payload: Vec<(Label, Cell)>,
    /// [`Label::NONE`] when the leaf consumes nothing.
    pub consume: Label,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Lit(TriBool),
    Not,
    /// Starts an `all` or an `any`.
    Open(Join),
    /// Takes the operand just evaluated into the `all` or `any` it belongs to; when that decides it, goes to the
    /// instruction at the position given (its [`Op::Close`]).
    Step(Join, u32),
    Close,
    Available { role: Label },
    Attr { role: Label, key: Arc<str>, value: Value },
    Relationship { source: Label, target: Label, dimension: Arc<str>, min: i64 },
    Knows { role: Label, fact: Arc<str> },
    Fact { key: Arc<str>, value: Value },
    EventOccurred { event: Label },
    EventMatched(Box<MatchOp>),
    EventWithin { event: Label, ticks: Tick },
    Outcome { node: Label, outcome: Label },
    Gate { gate: Label },
    Obligation { def: Label, status: ObligationStatus },
    LatestObligation { def: Label, status: ObligationStatus },
    AllObligationsDisposed,
    Assertion { proposition: Label },
    Disclosed { audience: Label, content: Label },
    TickAtLeast(Tick),
    RequestResult { expected: Text },
}

/// What a program reads besides the instance's own row: what decides when it must be run again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reads {
    /// It asks the world (availability, an attribute, a relationship, a belief, a fact).
    pub world: bool,
    /// The ticks at which a `tick_at_least` leaf becomes true.
    pub ticks: Vec<Tick>,
    /// The `event_within` leaves: the event type and the width of the window.
    pub windows: Vec<(Label, Tick)>,
    /// The world facts read by key, whoever they are about.
    pub facts: Vec<Label>,
    /// The roles whose entity the world is asked about, with the attribute asked for ([`Label::NONE`]: anything of
    /// the entity).
    pub role_fields: Vec<(Label, Label)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Program {
    pub ops: Vec<Op>,
    pub reads: Reads,
    depth: usize,
}

impl Program {
    pub fn compile(expr: &CondExpr, names: &mut Names) -> Program {
        let mut program = Program::default();
        let mut depth = 0;
        program.emit(expr, names, 0, &mut depth);
        program.depth = depth;
        program
    }

    fn emit(&mut self, expr: &CondExpr, names: &mut Names, at: usize, depth: &mut usize) {
        *depth = (*depth).max(at);
        let op = match expr {
            CondExpr::Lit(b) => Op::Lit(*b),
            CondExpr::All(args) | CondExpr::Any(args) => {
                let join = if matches!(expr, CondExpr::All(_)) { Join::All } else { Join::Any };
                *depth = (*depth).max(at + 1);
                self.ops.push(Op::Open(join));
                let mut steps = Vec::with_capacity(args.len());
                for arg in args {
                    self.emit(arg, names, at + 1, depth);
                    steps.push(self.ops.len());
                    self.ops.push(Op::Step(join, 0));
                }
                let close = self.ops.len() as u32;
                for step in steps {
                    self.ops[step] = Op::Step(join, close);
                }
                Op::Close
            }
            CondExpr::Not(inner) => {
                self.emit(inner, names, at, depth);
                Op::Not
            }
            CondExpr::EntityAvailable { role } => {
                let role = names.intern(role);
                self.reads.world = true;
                self.reads.role_fields.push((role, Label::NONE));
                Op::Available { role }
            }
            CondExpr::EntityAttrEquals { role, key, value } => {
                let role = names.intern(role);
                self.reads.world = true;
                self.reads.role_fields.push((role, names.intern(key)));
                Op::Attr { role, key: Arc::from(key.as_str()), value: value.clone() }
            }
            CondExpr::RelationshipAtLeast { source_role, target_role, dimension, min_value } => {
                let (source, target) = (names.intern(source_role), names.intern(target_role));
                self.reads.world = true;
                self.reads.role_fields.push((source, Label::NONE));
                self.reads.role_fields.push((target, Label::NONE));
                Op::Relationship { source, target, dimension: Arc::from(dimension.as_str()), min: *min_value }
            }
            CondExpr::ObserverKnows { observer_role, fact_id } => {
                let role = names.intern(observer_role);
                self.reads.world = true;
                self.reads.role_fields.push((role, Label::NONE));
                Op::Knows { role, fact: Arc::from(fact_id.as_str()) }
            }
            CondExpr::WorldFactEquals { key, value } => {
                self.reads.world = true;
                self.reads.facts.push(names.intern(key));
                Op::Fact { key: Arc::from(key.as_str()), value: value.clone() }
            }
            CondExpr::EventOccurred { event_type } => Op::EventOccurred { event: names.intern(event_type) },
            CondExpr::EventMatched { event_type, scope, role_id, payload_equals, consume } => Op::EventMatched(Box::new(MatchOp {
                event: names.intern(event_type),
                scope: *scope,
                role: role_id.as_deref().map_or(Label::NONE, |r| names.intern(r)),
                payload: payload_equals.iter().map(|(k, v)| (names.intern(k), named_cell(v, names))).collect(),
                consume: consume.as_deref().map_or(Label::NONE, |c| names.intern(c)),
            })),
            CondExpr::EventWithin { event_type, ticks } => {
                let event = names.intern(event_type);
                self.reads.windows.push((event, *ticks));
                Op::EventWithin { event, ticks: *ticks }
            }
            CondExpr::NodeOutcomeIs { node_id, outcome_id } => Op::Outcome { node: names.intern(node_id), outcome: names.intern(outcome_id) },
            CondExpr::GateActive { gate_id } => Op::Gate { gate: names.intern(gate_id) },
            CondExpr::ObligationIs { obligation_def_id, status } => Op::Obligation { def: names.intern(obligation_def_id), status: *status },
            CondExpr::LatestObligationIs { obligation_def_id, status } => Op::LatestObligation { def: names.intern(obligation_def_id), status: *status },
            CondExpr::AllObligationsDisposed => Op::AllObligationsDisposed,
            CondExpr::HasAssertion { proposition } => Op::Assertion { proposition: names.intern(proposition) },
            CondExpr::AudienceDisclosed { audience_id, content_ref } => Op::Disclosed { audience: names.intern(audience_id), content: names.intern(content_ref) },
            CondExpr::TickAtLeast(t) => {
                self.reads.ticks.push(*t);
                Op::TickAtLeast(*t)
            }
            CondExpr::RequestResultIs { expected } => Op::RequestResult { expected: expected.as_str().into() },
        };
        self.ops.push(op);
    }

    /// Whether the program reads anything the domain is not told has changed: the world, or the clock.
    pub fn reads_outside(&self) -> bool {
        self.reads.world || !self.reads.ticks.is_empty() || !self.reads.windows.is_empty()
    }
}

/// The cell a row holds for a value an event or a condition gives: a text is a name and is held as its label, so two
/// equal values are two equal cells and are compared as numbers.
pub(crate) fn named_cell(value: &Value, names: &mut Names) -> Cell {
    match value {
        Value::Str(text) => Cell::Label(names.intern(text)),
        Value::Null => Cell::Null,
        Value::Unknown => Cell::Unknown,
        Value::Bool(b) => Cell::Bool(*b),
        Value::Int(i) => Cell::Int(*i),
        other => Cell::Data(Arc::new(other.clone())),
    }
}

/// The value a cell made by [`named_cell`] was made of.
pub(crate) fn cell_value(cell: &Cell, names: &Names) -> Value {
    match cell {
        Cell::Absent | Cell::Null => Value::Null,
        Cell::Unknown => Value::Unknown,
        Cell::Bool(b) => Value::Bool(*b),
        Cell::Int(i) => Value::Int(*i),
        Cell::Label(l) => Value::Str(names.name(*l).into()),
        Cell::Data(v) => (**v).clone(),
        Cell::Rows(batch) => batch.to_value(&names.labels().read()),
    }
}

/// What a program is run against: the world at the frontier, the instance's row, and the bindings of the candidate
/// or the occurrence the condition is asked of.
pub(crate) struct EvalCx<'a> {
    pub world: &'a dyn WorldView,
    pub names: &'a Names,
    pub inst: &'a InstanceRow,
    pub bindings: &'a Bound,
    pub request_status: Option<&'a str>,
}

fn tri(answer: Option<bool>) -> TriBool {
    match answer {
        Some(true) => TriBool::True,
        Some(false) => TriBool::False,
        None => TriBool::Unknown,
    }
}

fn truth(b: bool) -> TriBool {
    if b {
        TriBool::True
    } else {
        TriBool::False
    }
}

impl EvalCx<'_> {
    /// The first entity bound to `role` for this candidate, as the world names it.
    fn first(&self, role: Label) -> Option<&str> {
        self.bindings.get(role).and_then(|ents| ents.first()).map(|e| self.names.name(*e))
    }

    /// The recorded events an `event_matched` leaf matches, less those consumed under its scope, and the next event
    /// of each run left in the world's journal that it matches; `None` when the role it reads is not bound.
    pub fn matching<'a>(&'a self, m: &'a MatchOp) -> Option<impl Iterator<Item = &'a MatchedRow> + 'a> {
        let entities: &[Label] = match m.scope {
            EventScope::Global => &[],
            EventScope::Instance => &self.inst.targets,
            EventScope::Role => {
                let role = m.role.some()?;
                let bound: &[Label] = match self.bindings.get(role) {
                    Some(ents) => ents,
                    None => &self.inst.bindings.get(role)?.entities,
                };
                if bound.is_empty() {
                    return None;
                }
                bound
            }
        };
        let consumed = m.consume.some().and_then(|scope| self.inst.consumed.get(scope));
        let mention = &self.inst.mention_keys;
        Some(self.inst.matched.iter().chain(self.inst.paged.iter().map(|run| &run.next)).filter(move |ev| {
            ev.event_type == m.event
                && m.payload.iter().all(|(key, wanted)| ev.field(*key) == Some(wanted))
                && (m.scope == EventScope::Global || entities.iter().any(|e| ev.mentions(*e, mention)))
                && consumed.map_or(true, |ids| !ids.contains(&ev.event_id))
        }))
    }

    fn leaf(&self, op: &Op) -> TriBool {
        match op {
            Op::Available { role } => match self.first(*role) {
                None => TriBool::Unknown,
                Some(entity) => tri(self.world.entity_available(entity)),
            },
            Op::Attr { role, key, value } => match self.first(*role) {
                None => TriBool::Unknown,
                Some(entity) => match self.world.entity_attr(entity, key) {
                    None | Some(Value::Unknown) => TriBool::Unknown,
                    Some(actual) => truth(actual == *value),
                },
            },
            Op::Relationship { source, target, dimension, min } => match (self.first(*source), self.first(*target)) {
                (Some(src), Some(dst)) => match self.world.relationship(src, dst, dimension) {
                    Some(found) => truth(found >= *min),
                    None => TriBool::Unknown,
                },
                _ => TriBool::Unknown,
            },
            Op::Knows { role, fact } => match self.first(*role) {
                None => TriBool::Unknown,
                Some(observer) => tri(self.world.observer_knows(observer, fact)),
            },
            Op::Fact { key, value } => match self.world.fact(key) {
                None | Some(Value::Unknown) => TriBool::Unknown,
                Some(actual) => truth(actual == *value),
            },
            Op::EventOccurred { event } => truth(self.inst.saw(*event, self.names)),
            Op::EventMatched(m) => match self.matching(m) {
                None => TriBool::Unknown,
                Some(mut hits) => {
                    // A seen type stands for an event of it when nothing narrows the match; a consumed scope counts
                    // events by id, so only a record will do.
                    let seen = m.scope == EventScope::Global && m.payload.is_empty() && m.consume.is_none() && self.inst.saw(m.event, self.names);
                    truth(hits.next().is_some() || seen)
                }
            },
            Op::EventWithin { event, ticks } => truth(matches!(self.inst.event_last_tick.get(*event), Some(last) if self.world.tick() - *last <= *ticks)),
            Op::Outcome { node, outcome } => truth(self.inst.occurrences.iter().any(|o| o.node == *node && o.outcome == *outcome)),
            Op::Gate { gate } => truth(self.inst.gates.contains(*gate)),
            Op::Obligation { def, status } => truth(self.inst.obligations.iter().any(|o| o.def == *def && o.status == *status)),
            Op::LatestObligation { def, status } => {
                // The obligations are in the order of their ids: of those opened at the latest tick, the last one.
                let mut latest: Option<&crate::table::ObligationRow> = None;
                for o in self.inst.obligations.iter().filter(|o| o.def == *def) {
                    if latest.map_or(true, |l| o.created_tick >= l.created_tick) {
                        latest = Some(o);
                    }
                }
                truth(latest.map_or(false, |o| o.status == *status))
            }
            Op::AllObligationsDisposed => truth(self.inst.obligations.iter().all(|o| !o.closure_required || o.status.is_terminal())),
            Op::Assertion { proposition } => truth(self.inst.assertions.iter().any(|a| a.proposition == *proposition && a.active)),
            Op::Disclosed { audience, content } => truth(self.inst.disclosures.iter().any(|d| d.audience == *audience && d.content_ref == *content && d.acknowledged)),
            Op::TickAtLeast(t) => truth(self.world.tick() >= *t),
            Op::RequestResult { expected } => match self.request_status {
                None => TriBool::Unknown,
                Some(actual) => truth(actual == expected.as_str()),
            },
            Op::Lit(_) | Op::Not | Op::Open(_) | Op::Step(..) | Op::Close => unreachable!("not a leaf"),
        }
    }

    /// Runs the program: its value, and how many predicate leaves it read.
    pub fn run(&self, program: &Program) -> (TriBool, usize) {
        const ROOM: usize = 16;
        let mut near = [TriBool::True; ROOM];
        let mut far: Vec<TriBool> = if program.depth > ROOM { vec![TriBool::True; program.depth] } else { Vec::new() };
        let stack: &mut [TriBool] = if program.depth > ROOM { &mut far } else { &mut near };
        let (mut top, mut value, mut leaves, mut pc) = (0usize, TriBool::True, 0usize, 0usize);
        while pc < program.ops.len() {
            match &program.ops[pc] {
                Op::Lit(b) => value = *b,
                Op::Not => value = value.not(),
                Op::Open(join) => {
                    stack[top] = if *join == Join::All { TriBool::True } else { TriBool::False };
                    top += 1;
                }
                Op::Step(join, close) => {
                    let decided = if *join == Join::All { TriBool::False } else { TriBool::True };
                    if value == decided {
                        stack[top - 1] = decided;
                        pc = *close as usize;
                        continue;
                    }
                    if value == TriBool::Unknown {
                        stack[top - 1] = TriBool::Unknown;
                    }
                }
                Op::Close => {
                    top -= 1;
                    value = stack[top];
                }
                leaf => {
                    value = self.leaf(leaf);
                    leaves += 1;
                }
            }
            pc += 1;
        }
        (value, leaves)
    }
}
