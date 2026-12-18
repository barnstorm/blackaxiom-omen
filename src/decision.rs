//! The decision point for who fills a narrative role (spec 11, 11.1).
//!
//! Spec 11 asks a role for a "selection predicate" and a "ranking expression". Neither is built as content yet, so
//! the run-time does not rank (they were held back by a ruling until 2026-12-17; ARCHITECTURE.md decision D11
//! withdrew it and kept this decision point). It enumerates the eligible entities in stable id order and puts them as a message to
//! whoever holds decision authority: a host callback, a decision provider, or nobody. With nobody, the first is taken
//! (the fixed-order default). The message carries the alternatives and the reason each other entity was rejected, so
//! an author and a host can see what was on offer; the selection trace records who was taken and on whose word.
//!
//! No score formula, no policy language: the point carries candidates and nothing else.

use nexus::{Tick, Value};

/// An entity of the role's type that is not a candidate, and the one reason it was turned away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedCandidate {
    pub entity_id: String,
    pub reason: String,
}

/// Why a candidate was rejected (spec 11.1 steps 4 and 8: applied predicates, recorded reason codes).
pub mod reason {
    /// The world says the entity is not available.
    pub const UNAVAILABLE: &str = "UNAVAILABLE";
    /// The world cannot say whether the entity is available.
    pub const AVAILABILITY_UNKNOWN: &str = "AVAILABILITY_UNKNOWN";
    /// The entity fills a role this one must differ from.
    pub const DISTINCT_FROM: &str = "DISTINCT_FROM";
    /// The role requires a fact, and the world does not say the entity knows it.
    pub const REQUIRED_FACT_NOT_KNOWN: &str = "REQUIRED_FACT_NOT_KNOWN";
}

/// Whose word the binding is.
pub mod source {
    /// The first eligible candidate in stable id order: the fixed-order default (rule 3).
    pub const FIXED_ORDER: &str = "FIXED_ORDER";
    /// The decision point chose.
    pub const HOST: &str = "HOST";
}

/// A choice put to the decision point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecisionRequest {
    /// Who fills one place of a role of a node of a graph instance. `candidates` are the eligible entities in
    /// stable id order, without those already chosen for the role's earlier places: the first is what the
    /// fixed-order default takes. `rejected` are the other entities of the role's type, each with its reason.
    /// A role with several places is asked once for each place.
    FillRole {
        instance_id: String,
        node_id: String,
        role_id: String,
        tick: Tick,
        candidates: Vec<String>,
        rejected: Vec<RejectedCandidate>,
    },
}

/// The answer: take candidate `i`, or fill no more of the role this time. A `Choose` beyond the candidates counts
/// as a decline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionAnswer {
    Choose(usize),
    Decline,
}

impl DecisionRequest {
    pub fn candidate_count(&self) -> usize {
        match self {
            DecisionRequest::FillRole { candidates, .. } => candidates.len(),
        }
    }

    /// The fixed-order default (AGENTS.md rule 3): the first candidate, else nothing.
    pub fn default_answer(&self) -> DecisionAnswer {
        if self.candidate_count() > 0 {
            DecisionAnswer::Choose(0)
        } else {
            DecisionAnswer::Decline
        }
    }

    /// The request as data any host can read, with no domain types.
    pub fn to_value(&self) -> Value {
        match self {
            DecisionRequest::FillRole { instance_id, node_id, role_id, tick, candidates, rejected } => Value::map([
                ("kind", "fill_role".into()),
                ("instance_id", instance_id.as_str().into()),
                ("node_id", node_id.as_str().into()),
                ("role_id", role_id.as_str().into()),
                ("tick", (*tick).into()),
                ("candidates", Value::List(candidates.iter().map(|c| c.as_str().into()).collect())),
                (
                    "rejected",
                    Value::List(rejected.iter().map(|r| Value::map([("entity_id", r.entity_id.as_str().into()), ("reason", r.reason.as_str().into())])).collect()),
                ),
            ]),
        }
    }
}

/// Whoever answers the domain's choices. The domain never calls into a provider's own types.
pub trait DecisionPoint {
    fn decide(&mut self, request: &DecisionRequest) -> DecisionAnswer;
}

impl<F: FnMut(&DecisionRequest) -> DecisionAnswer> DecisionPoint for F {
    fn decide(&mut self, request: &DecisionRequest) -> DecisionAnswer {
        self(request)
    }
}

/// What was put for one role, and what came of it: kept in the selection trace of the occurrence (spec 11.1 step 8,
/// 23) and shown by the candidate explanation (spec 24.1, 24.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleChoice {
    pub role_id: String,
    /// The eligible entities, in the order offered: the alternatives.
    pub candidates: Vec<String>,
    /// The entities of the role's type that were not candidates, each with its reason.
    pub rejected: Vec<RejectedCandidate>,
    /// Who was taken, one for each place filled.
    pub chosen: Vec<String>,
    /// [`source::FIXED_ORDER`] or [`source::HOST`].
    pub source: String,
}

fn strs(v: &[String]) -> Value {
    Value::List(v.iter().map(|x| x.as_str().into()).collect())
}

fn strs_back(v: &Value, key: &str) -> nexus::Result<Vec<String>> {
    nexus::message::req(v, key)?
        .as_list()
        .ok_or_else(|| nexus::NexusError::new(nexus::ErrorCode::InvalidSchema, format!("field {key:?} must be a list")))?
        .iter()
        .map(|x| x.as_str().map(str::to_string).ok_or_else(|| nexus::NexusError::new(nexus::ErrorCode::InvalidSchema, format!("field {key:?} must hold strings"))))
        .collect()
}

impl RoleChoice {
    /// The record kept in a checkpoint with the selection trace it belongs to (spec 23, 27.1).
    pub fn to_value(&self) -> Value {
        Value::map([
            ("role_id", self.role_id.as_str().into()),
            ("candidates", strs(&self.candidates)),
            ("rejected", Value::List(self.rejected.iter().map(|r| Value::map([("entity_id", r.entity_id.as_str().into()), ("reason", r.reason.as_str().into())])).collect())),
            ("chosen", strs(&self.chosen)),
            ("source", self.source.as_str().into()),
        ])
    }

    pub fn from_value(v: &Value) -> nexus::Result<Self> {
        use nexus::message::{req, req_str};
        let rejected = req(v, "rejected")?
            .as_list()
            .ok_or_else(|| nexus::NexusError::new(nexus::ErrorCode::InvalidSchema, "field \"rejected\" must be a list"))?
            .iter()
            .map(|r| Ok(RejectedCandidate { entity_id: req_str(r, "entity_id")?, reason: req_str(r, "reason")? }))
            .collect::<nexus::Result<Vec<_>>>()?;
        Ok(RoleChoice { role_id: req_str(v, "role_id")?, candidates: strs_back(v, "candidates")?, rejected, chosen: strs_back(v, "chosen")?, source: req_str(v, "source")? })
    }
}
