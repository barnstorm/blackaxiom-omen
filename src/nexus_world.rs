//! OMEN reading a world through NEXUS's provider contract (NEXUS §8, §12.3; ARC-005).
//!
//! Any world that implements `nexus::Provider` (EDICT, the game's own world, an external service) can be
//! given to a domain through `ProviderView`, which answers the domain's `WorldView` questions with the
//! shared query shapes (`nexus::SharedQuery`). This module links only NEXUS.

use crate::provider::{EntityTypeAnswer, WorldView};
use nexus::{json, ErrorCode, Observer, Provider, Receipt, Result, SharedQuery, Tick, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// A `nexus::Provider` as the domain reads it. The domain's `world_id` must be the provider's instance id.
pub struct ProviderView<'a> {
    pub provider: &'a dyn Provider,
    pub observer: Observer,
    /// The provider's instance id, read once: it is the domain's `world_id`.
    id: String,
    /// How many events one page of the world's journal holds (spec 28: "event page size"): the domain's configured
    /// `RetentionLimits::event_page_size`, or the default page.
    page_size: usize,
    /// Optional pinned frontier for spec 20 consistent-snapshot reads and spec 19.1 old-frontier resumption.
    frontier: Option<nexus::Frontier>,
    /// Whether `query_at(Some(&frontier), ...)` is passed to the provider (true when supported; false falls back to
    /// `query_at(None, ...)` with mid-epoch frontier drift detection).
    use_frontier_in_query: bool,
    /// Set when a pinned snapshot expires (`STALE_CURSOR`) or drifts (`FRONTIER_DRIFT`) mid-epoch (spec 20).
    expired_reason: RefCell<Option<String>>,
    /// At a pinned frontier, the types whose list was read and who is on it: for a world that does not answer
    /// [`Provider::entity_is`], each list is read once and not once for each entity asked about.
    listed: RefCell<BTreeMap<String, BTreeSet<String>>>,
}

impl<'a> ProviderView<'a> {
    pub fn new(provider: &'a dyn Provider, observer: Observer) -> Self {
        let id = provider.describe().instance_id;
        ProviderView {
            provider,
            observer,
            id,
            page_size: crate::schema::RetentionLimits::default().event_page_size,
            frontier: None,
            use_frontier_in_query: false,
            expired_reason: RefCell::new(None),
            listed: RefCell::default(),
        }
    }

    /// A view whose pages of the world's journal hold `page_size` events (the domain's `event_page_size()`).
    pub fn with_page_size(provider: &'a dyn Provider, observer: Observer, page_size: usize) -> Self {
        let id = provider.describe().instance_id;
        ProviderView {
            provider,
            observer,
            id,
            page_size: page_size.max(1),
            frontier: None,
            use_frontier_in_query: false,
            expired_reason: RefCell::new(None),
            listed: RefCell::default(),
        }
    }
}

impl ProviderView<'_> {
    fn query_provider(&self, q: &Value) -> Result<nexus::provider::ProjectionPage> {
        if let Some(pinned) = &self.frontier {
            if self.use_frontier_in_query {
                let res = self.provider.query_at(Some(pinned), q, &self.observer);
                if let Err(e) = &res {
                    if e.code == ErrorCode::StaleCursor {
                        let mut slot = self.expired_reason.borrow_mut();
                        if slot.is_none() {
                            *slot = Some("STALE_CURSOR".into());
                        }
                    }
                }
                res
            } else {
                let res = self.provider.query_at(None, q, &self.observer);
                if let Ok(cur) = self.provider.get_frontier("world") {
                    if cur != *pinned {
                        let mut slot = self.expired_reason.borrow_mut();
                        if slot.is_none() {
                            *slot = Some("FRONTIER_DRIFT".into());
                        }
                    }
                }
                res
            }
        } else {
            self.provider.query_at(None, q, &self.observer)
        }
    }

    fn one(&self, q: SharedQuery) -> Option<Value> {
        let page = self.query_provider(&q.to_value()).ok()?;
        page.items.first().cloned()
    }
}

/// Each question is one of the shared query shapes (`nexus::SharedQuery`), so any world answers it: EDICT, the game's
/// own world, an external service. Membership, quantities, counts and thresholds are the world's facts and
/// attributes under the world's own names (the `predicate` and `attribute` kinds of the shared vocabulary); OMEN
/// asks and compares for equality. See [`WorldView`].
impl WorldView for ProviderView<'_> {
    fn entity_hooks(&self, after: Option<nexus::HookCursor>, labels: &nexus::Labels) -> Option<nexus::EntityHooks> {
        self.provider.entity_hooks(after, self.frontier.as_ref(), &self.observer, labels)
    }

    fn relation_hooks(&self, after: Option<nexus::HookCursor>, labels: &nexus::Labels) -> Option<nexus::RelationHooks> {
        self.provider.relation_hooks(after, self.frontier.as_ref(), &self.observer, labels)
    }

    fn world_id(&self) -> &str {
        &self.id
    }

    fn tick(&self) -> Tick {
        if let Some(f) = &self.frontier {
            return f.tick;
        }
        self.provider.get_frontier("world").map(|f| f.tick).unwrap_or(0)
    }

    fn revision(&self) -> u64 {
        if let Some(f) = &self.frontier {
            return f.cursor;
        }
        self.provider.get_frontier("world").map(|f| f.cursor).unwrap_or(0)
    }

    fn provider_revision(&self) -> String {
        if let Some(f) = &self.frontier {
            return f.revision.0.clone();
        }
        self.provider
            .get_frontier("world")
            .map(|f| f.revision.0)
            .unwrap_or_else(|_| format!("r{}", self.revision()))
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
        self.query_provider(&SharedQuery::EntitiesOfType { entity_type: entity_type.into() }.to_value())
            .map(|p| p.items.iter().filter_map(|i| i.get("id").and_then(Value::as_str).map(str::to_string)).collect())
            .unwrap_or_default()
    }

    /// The world says it of the one entity where it can ([`Provider::entity_is`]). Otherwise the shared
    /// `entities_of_type` query answers the type: the entity is listed, or it is not (the world holds no
    /// entity of the type, or holds it as another). A provider that answers the query `UNSUPPORTED` (NEXUS's code for
    /// an operation it does not offer) declares that it does not answer for types (spec 20; rule 1); any other failed
    /// read cannot say, and binds nothing (spec 9.1).
    fn entity_type_answer(&self, entity_id: &str, entity_type: &str) -> EntityTypeAnswer {
        let answer = |listed: bool| if listed { EntityTypeAnswer::Of } else { EntityTypeAnswer::NotOf };
        if let Some(is) = self.provider.entity_is(entity_id, entity_type, self.frontier.as_ref(), &self.observer) {
            return answer(is);
        }
        if let Some(ids) = self.listed.borrow().get(entity_type) {
            return answer(ids.contains(entity_id));
        }
        match self.query_provider(&SharedQuery::EntitiesOfType { entity_type: entity_type.into() }.to_value()) {
            Ok(page) => {
                let ids: BTreeSet<String> = page.items.iter().filter_map(|i| i.get("id").and_then(Value::as_str)).map(str::to_string).collect();
                let is = ids.contains(entity_id);
                if self.frontier.is_some() {
                    self.listed.borrow_mut().insert(entity_type.into(), ids);
                }
                answer(is)
            }
            Err(e) if e.code == ErrorCode::Unsupported => EntityTypeAnswer::NotAnswered,
            Err(_) => EntityTypeAnswer::CannotSay,
        }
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

    fn check_frontier_available(&self) -> Result<()> {
        if self.frontier.is_none() {
            self.provider.get_frontier("world")?;
        }
        Ok(())
    }

    fn supports_snapshot_restart(&self) -> bool {
        true
    }

    fn snapshot_expired_reason(&self) -> Option<String> {
        self.expired_reason.borrow().clone()
    }

    fn snapshot_for_epoch<'a>(&'a self) -> Result<Option<Box<dyn WorldView + 'a>>> {
        if self.frontier.is_some() {
            return Ok(None);
        }
        let f = self.provider.get_frontier("world")?;
        let probe = SharedQuery::WorldFact { predicate: "__omen_frontier_probe__".into(), subject: None }.to_value();
        let use_frontier_in_query = match self.provider.query_at(Some(&f), &probe, &self.observer) {
            Err(e) if e.code == ErrorCode::Unsupported => false,
            _ => true,
        };
        Ok(Some(Box::new(ProviderView {
            provider: self.provider,
            observer: self.observer.clone(),
            id: self.id.clone(),
            page_size: self.page_size,
            frontier: Some(f),
            use_frontier_in_query,
            expired_reason: RefCell::new(None),
            listed: RefCell::default(),
        })))
    }

    fn at_frontier<'a>(&'a self, frontier: &nexus::Frontier) -> Result<Box<dyn WorldView + 'a>> {
        // Probe the provider at `Some(frontier)` via `query_at` (NEXUS §8): succeeds only if the provider retains
        // the requested historical snapshot; returns `STALE_CURSOR` or `UNSUPPORTED` otherwise.
        let probe = SharedQuery::WorldFact { predicate: "__omen_frontier_probe__".into(), subject: None }.to_value();
        self.provider.query_at(Some(frontier), &probe, &self.observer)?;
        Ok(Box::new(ProviderView {
            provider: self.provider,
            observer: self.observer.clone(),
            id: self.id.clone(),
            page_size: self.page_size,
            frontier: Some(frontier.clone()),
            use_frontier_in_query: true,
            expired_reason: RefCell::new(None),
            listed: RefCell::default(),
        }))
    }

    fn events_since(&self, after_cursor: u64) -> Vec<nexus::Event> {
        // The world's events as the observer may read them, unchanged: one event type (rule 2).
        // The world's journal through the contract (NEXUS §8): bounded by any pinned historical frontier cursor.
        let through = self.frontier.as_ref().map(|f| f.cursor);
        self.provider.read_events(nexus::journal::WORLD, after_cursor, through, &nexus::EventFilter::any(), &self.observer, self.page_size).map(|page| page.events.into_iter().map(nexus::Shared::into_inner).collect()).unwrap_or_default()
    }

    fn events_page_since(&self, after_cursor: u64) -> Result<(Vec<nexus::Event>, u64)> {
        // The world's journal through the contract (NEXUS §8): bounded by any pinned frontier cursor,
        // as the observer may read it, and the page's own cursor, which advances past what the observer may not
        // read (NEXUS §10, I-16). ProviderUnavailable, HistoryGap, and StaleCursor surface directly (spec 20, 22.2).
        let through = self.frontier.as_ref().map(|f| f.cursor);
        let (events, next_cursor) = match self.provider.read_events(nexus::journal::WORLD, after_cursor, through, &nexus::EventFilter::any(), &self.observer, self.page_size) {
            Ok(page) => (page.events.into_iter().map(nexus::Shared::into_inner).collect(), page.next_cursor),
            Err(e) if e.code == ErrorCode::StaleCursor => {
                let mut slot = self.expired_reason.borrow_mut();
                if slot.is_none() {
                    *slot = Some("STALE_CURSOR".into());
                }
                return Err(e);
            }
            Err(e) if matches!(e.code, ErrorCode::ProviderUnavailable | ErrorCode::HistoryGap) => return Err(e),
            Err(_) => (Vec::new(), after_cursor),
        };
        // Continuity (spec 19.1 step 2) is checked on what was shown: an unrestricted observer is shown everything the
        // page examined, so a sequence the page skips is a gap (AT-33). A scoped observer may have had events withheld,
        // and the page's cursor stands for them.
        if self.observer.unrestricted {
            if let Some((expected, got)) = crate::provider::skipped_sequence(after_cursor, &events) {
                return Err(crate::provider::history_gap(after_cursor, expected, got));
            }
        }
        Ok((events, next_cursor))
    }
}

impl nexus::NarrativeRunner for crate::domain::OmenDomain {
    fn join_wire(&mut self, wire: &nexus::Wire) {
        if !self.labels().same_space(wire.labels()) {
            self.share_labels(wire.labels().clone());
        }
        self.set_schemas(wire.schemas(Clone::clone));
    }

    /// One narrative epoch against the committed world frontier (B5). Never advances world time (I-10). A gap in the
    /// world's event stream is `history_gap`, and `code` names it `HISTORY_GAP` as the specification's result does
    /// (spec 22.2); what a caller does on it is the caller's (NEXUS §10). An epoch that left a candidate it could
    /// have selected because its limit was reached is `work_limit_reached`, and `code` names it
    /// `WORK_LIMIT_REACHED` (spec 19.2: "When a limit is reached, return `WORK_LIMIT_REACHED` and preserve pending
    /// work"); by default the candidates are in `deferred`. A later epoch selects them. An epoch stopped by a gap selects
    /// nothing, so the two never meet.
    ///
    /// A world that cannot be read now (`PROVIDER_UNAVAILABLE`) is reported in the same way, as the epoch's `code`: the
    /// narrative is sound and has evaluated nothing, its state and its place in the world's stream are as they were,
    /// and the next epoch processes what this one could not read. It is the world's failure and not the narrative's,
    /// so it is not this call's error: the parts that do not depend on the read complete their tick (NEXUS §20:
    /// "Suspend dependent scopes when providers fail. Continue independent scopes").
    fn run_epoch(&mut self, world: &dyn Provider, observer: &Observer, budget: usize) -> Result<Value> {
        let view = ProviderView::with_page_size(world, observer.clone(), self.event_page_size());
        let r = match self.process_epoch(&view, budget) {
            Err(e) if e.code == ErrorCode::ProviderUnavailable => {
                return Ok(Value::map([
                    ("events_processed", 0.into()),
                    ("occurrences_selected", 0.into()),
                    ("requests_created", 0.into()),
                    ("work_limit_reached", false.into()),
                    ("history_gap", false.into()),
                    ("code", ErrorCode::ProviderUnavailable.as_str().into()),
                    ("message", e.message.as_str().into()),
                ]))
            }
            r => r?,
        };
        let deferred = self.reports_deferred().then(|| {
            let visible = r.deferred.values(|i, n| observer.unrestricted || observer.may_read(self.node_visibility(i, n)));
            ("deferred", Value::List(visible))
        });
        Ok(Value::map([
            ("tick", r.tick.into()),
            ("revision", (r.revision as i64).into()),
            ("events_processed", (r.events_processed as i64).into()),
            ("occurrences_selected", (r.occurrences_selected as i64).into()),
            ("requests_created", (r.requests_created as i64).into()),
            ("work_limit_reached", r.work_limit_reached.into()),
            ("history_gap", r.history_gap.into()),
            ("continuation", r.continuation.as_deref().map_or(Value::Null, Value::from)),
            ("merge_rule", r.merge_rule.as_str().into()),
            ("merged_gateway_sequences", Value::List(r.merged_gateway_sequences.iter().map(|s| (*s as i64).into()).collect())),
            (
                "code",
                if r.history_gap {
                    ErrorCode::HistoryGap.as_str().into()
                } else if r.work_limit_reached {
                    ErrorCode::WorkLimitReached.as_str().into()
                } else {
                    Value::Null
                },
            ),
        ].into_iter().chain(deferred)))
    }

    /// The outbox's open requests (B6), as data any host can read (OMEN spec 16, 6; NEXUS §12.3, §14). Each entry
    /// carries every spec 16 field — `request_id`, `occurrence_id`, `attempt`, `target_adapter`, `action_type`,
    /// `parameters`, `binding_references` (`[{role_id, provider_id, world_id, entity_type, entity_id}]`),
    /// `schema_version`, `expected_provider_revision` (the world provider's frontier revision for `"world"` requests,
    /// `Null` for `"host"` and `"disclosure"`), `created_tick`, `deadline_tick`, `correlation_id`, `status` — plus
    /// `instance_id`, `graph_id`, and `actor_id` at the top level: the composition reads `actor_id` and `graph_id`
    /// there to put a request that names an actor to that actor's decision authority, and to the world only on its
    /// acceptance (NEXUS §14; AUTH-003, AUTH-004). The actor is the one the node's role bound, kept in the parameters
    /// as before; a request naming no actor says `Null`.
    ///
    /// A request whose occurrence was invalidated is `cancel_requested`: it is not listed for sending, since the
    /// development no longer wants it; `read_pending_requests` still shows it to a host that reconciles.
    fn pending_requests(&self) -> Vec<Value> {
        self.read_pending_requests(None)
            .iter()
            .filter(|r| r.status != crate::state::RequestStatus::CancelRequested && !self.is_request_held_by_suspension(r))
            .map(|r| {
                let actor_id = r.parameters.get("actor_id").and_then(Value::as_str).map_or(Value::Null, Value::from);
                let graph_id = self.instances.get(&r.instance_id).map_or(Value::Null, |i| i.graph_id.as_str().into());
                let binding_references = Value::List(r.binding_references.iter().map(crate::state::BindingReference::to_value).collect());
                Value::map([
                    ("request_id", r.request_id.as_str().into()),
                    ("instance_id", r.instance_id.as_str().into()),
                    ("graph_id", graph_id),
                    ("occurrence_id", r.occurrence_id.as_str().into()),
                    ("actor_id", actor_id),
                    ("target_adapter", r.target_adapter.as_str().into()),
                    ("action_type", r.action_type.as_str().into()),
                    ("parameters", r.parameters.clone()),
                    ("binding_references", binding_references),
                    ("schema_version", (r.schema_version as i64).into()),
                    ("expected_provider_revision", r.expected_provider_revision.as_deref().map_or(Value::Null, Value::from)),
                    ("created_tick", r.created_tick.into()),
                    ("deadline_tick", r.deadline_tick.map_or(Value::Null, Value::from)),
                    ("correlation_id", r.correlation_id.as_str().into()),
                    ("attempt", (r.attempt as i64).into()),
                    ("status", r.status.as_str().into()),
                ])
            })
            .collect()
    }

    /// An input the domain accepts (receipts and task results, acknowledgements, dispositions, suspend,
    /// resume, replacement), under the caller's operation id (NEXUS §9).
    fn submit_narrative_input(&mut self, operation_id: &str, input_type: &str, payload: Value) -> Result<Receipt> {
        let _ = json::hash(&payload);
        let issuer = payload.get("issuer_id").and_then(Value::as_str).map(str::to_string);
        let expected_rev = match payload.get("expected_revision") {
            Some(Value::Int(n)) if *n >= 0 => Some(format!("r{n}")),
            Some(Value::Str(s)) => Some(s.to_string()),
            _ => None,
        };
        self.submit_input_internal(
            operation_id,
            input_type,
            issuer.as_deref(),
            expected_rev.as_deref(),
            None,
            payload,
        )
    }
}
