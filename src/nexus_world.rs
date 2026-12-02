//! OMEN reading a world through NEXUS's provider contract (NEXUS §8, §12.3; ARC-005).
//!
//! Any world that implements `nexus::Provider` (EDICT, the game's own world, an external service) can be
//! given to a domain through `ProviderView`, which answers the domain's `WorldView` questions with the
//! shared query shapes (`nexus::SharedQuery`). This module links only NEXUS.

use crate::provider::{ProviderWorldEvent, WorldView};
use nexus::{json, Observer, Provider, Receipt, Result, SharedQuery, Tick, Value};
use std::collections::BTreeSet;

/// A `nexus::Provider` as the domain reads it. The domain's `world_id` must be the provider's instance id.
pub struct ProviderView<'a> {
    pub provider: &'a dyn Provider,
    pub observer: Observer,
    /// The provider's instance id, read once: it is the domain's `world_id`.
    id: String,
}

impl<'a> ProviderView<'a> {
    pub fn new(provider: &'a dyn Provider, observer: Observer) -> Self {
        let id = provider.describe().instance_id;
        ProviderView { provider, observer, id }
    }
}

impl ProviderView<'_> {
    fn one(&self, q: SharedQuery) -> Option<Value> {
        let page = self.provider.query_at(None, &q.to_value(), &self.observer).ok()?;
        page.items.first().cloned()
    }
}

/// Each question is one of the shared query shapes (`nexus::SharedQuery`), so any world answers it: EDICT, the game's
/// own world, an external service. Membership, quantities, counts and thresholds are the world's facts and
/// attributes under the world's own names (the `predicate` and `attribute` kinds of the shared vocabulary); OMEN
/// asks and compares for equality. See [`WorldView`].
impl WorldView for ProviderView<'_> {
    fn world_id(&self) -> &str {
        &self.id
    }

    fn tick(&self) -> Tick {
        self.provider.get_frontier("world").map(|f| f.tick).unwrap_or(0)
    }

    fn revision(&self) -> u64 {
        self.provider.get_frontier("world").map(|f| f.cursor).unwrap_or(0)
    }

    fn cursor(&self) -> u64 {
        self.revision()
    }

    fn capabilities(&self) -> BTreeSet<String> {
        self.provider.describe().capabilities
    }

    fn entity_available(&self, entity_id: &str) -> Option<bool> {
        self.one(SharedQuery::EntityAvailable { entity_id: entity_id.into() })?.get("available").and_then(Value::as_bool)
    }

    fn entity_attr(&self, entity_id: &str, key: &str) -> Option<Value> {
        self.one(SharedQuery::EntityAttr { entity_id: entity_id.into(), key: key.into() })?.get("value").cloned()
    }

    fn entities_of_type(&self, entity_type: &str) -> Vec<String> {
        self.provider
            .query_at(None, &SharedQuery::EntitiesOfType { entity_type: entity_type.into() }.to_value(), &self.observer)
            .map(|p| p.items.iter().filter_map(|i| i.get("id").and_then(Value::as_str).map(str::to_string)).collect())
            .unwrap_or_default()
    }

    fn relationship(&self, src: &str, dst: &str, dimension: &str) -> Option<i64> {
        self.one(SharedQuery::Relationship { from: src.into(), to: dst.into(), dimension: dimension.into() })?.get("value").and_then(Value::as_int)
    }

    fn observer_knows(&self, observer_id: &str, fact_id: &str) -> Option<bool> {
        self.one(SharedQuery::ObserverKnows { observer_id: observer_id.into(), predicate: fact_id.into() })?.get("knows").and_then(Value::as_bool)
    }

    fn fact(&self, key: &str) -> Option<Value> {
        self.one(SharedQuery::WorldFact { predicate: key.into(), subject: None })?.get("value").cloned()
    }

    fn events_since(&self, after_cursor: u64) -> Vec<ProviderWorldEvent> {
        let Ok(page) = self.provider.read_events(after_cursor, 4096, &self.observer) else { return Vec::new() };
        page.events
            .iter()
            .map(|e| {
                let mut payload = e.payload.as_map().cloned().unwrap_or_default();
                payload.insert("subjects".into(), Value::List(e.subject_ids.iter().map(|s| s.as_str().into()).collect()));
                payload.insert("actor".into(), e.actor_id.as_deref().map_or(Value::Null, Value::from));
                payload.insert("event_id".into(), e.event_id.as_str().into());
                ProviderWorldEvent { sequence: e.sequence, tick: e.tick, event_type: e.event_type.clone(), payload: Value::Map(payload) }
            })
            .collect()
    }
}

impl nexus::NarrativeRunner for crate::domain::OmenDomain {
    /// One narrative epoch against the committed world frontier (B5). Never advances world time (I-10).
    fn run_epoch(&mut self, world: &dyn Provider, observer: &Observer, budget: usize) -> Result<Value> {
        let view = ProviderView::new(world, observer.clone());
        let r = self.process_epoch(&view, budget)?;
        Ok(Value::map([
            ("tick", r.tick.into()),
            ("revision", (r.revision as i64).into()),
            ("events_processed", (r.events_processed as i64).into()),
            ("occurrences_selected", (r.occurrences_selected as i64).into()),
            ("requests_created", (r.requests_created as i64).into()),
            ("work_limit_reached", r.work_limit_reached.into()),
            ("history_gap", r.history_gap.into()),
            (
                "deferred",
                Value::List(r.deferred.iter().map(|(i, n, why)| Value::map([("instance_id", i.as_str().into()), ("node_id", n.as_str().into()), ("reason", why.as_str().into())])).collect()),
            ),
        ]))
    }

    /// The outbox's open requests (B6), as data any host can read.
    fn pending_requests(&self) -> Vec<Value> {
        self.read_pending_requests(None)
            .iter()
            .map(|r| {
                Value::map([
                    ("request_id", r.request_id.as_str().into()),
                    ("instance_id", r.instance_id.as_str().into()),
                    ("occurrence_id", r.occurrence_id.as_str().into()),
                    ("target_adapter", r.target_adapter.as_str().into()),
                    ("action_type", r.action_type.as_str().into()),
                    ("parameters", r.parameters.clone()),
                    ("created_tick", r.created_tick.into()),
                    ("deadline_tick", r.deadline_tick.map_or(Value::Null, Value::from)),
                    ("correlation_id", r.correlation_id.as_str().into()),
                    ("status", r.status.as_str().into()),
                ])
            })
            .collect()
    }

    /// An input the domain accepts (receipts and task results, acknowledgements, dispositions, suspend,
    /// resume, replacement), under the caller's operation id (NEXUS §9).
    fn submit_narrative_input(&mut self, operation_id: &str, input_type: &str, payload: Value) -> Result<Receipt> {
        let _ = json::hash(&payload);
        self.submit_input(operation_id, input_type, None, payload)
    }
}
