# BlackAxiom OMEN

**What it is for.** OMEN evaluates, coordinates and resolves conditional developments in a changing state: what may happen, when it becomes eligible, what it obliges, and how it ends. A quest or a story beat is one use. OMEN does not change world state itself (it asks through its outbox) and does not choose for actors. How the packages divide the work: [BlackAxiom architecture](https://github.com/barnstorm/blackaxiom-nexus/blob/main/ARCHITECTURE.md).

Conditional Narrative Graph Engine (CNG). Depends only on `blackaxiom-nexus` (`../blackaxiom-nexus`). Operates standalone with `ReferenceNarrativeWorld` or integrated with EDICT / any world provider through `WorldView`.

```
cargo test
cargo run --release --bin omen -- scenario
cargo run --release --bin omen -- analyze
```

## What is built

Every acceptance test of spec 30 (AT-01 to AT-48) is asserted by a named test that runs the domain; the index at the
top of `tests/omen_acceptance.rs` says which test asserts which. The ten invariants of spec 30.1 are checked by
`check_invariants`, each failure naming its number, and in development and test builds after every committed input
and epoch (`tests/invariants.rs`).

- **Three-Valued Logic & Predicates (`omen::logic`)**: Kleene `TriBool` (`True`, `False`, `Unknown`), typed `CondExpr` evaluation with leaf traces, unknown never authorizing selection, static contradiction detection, and historical event triggers consumed once per named consumption scope (`AT-03`, `AT-04`, `AT-07`, `AT-35`).
- **Graph Schema & Validation (`omen::schema`, `omen::domain`)**: `ContentPack` with a manifest hash over each graph's whole definition, `GraphDef`, `NodeDef` (`observe`, `world_action`, `host_task`, `disclose`, `narrative`; timeout, invalidation and failure policy), `EdgeDef` (all 9 semantic edge types, acting at run time; see "Edges"), `RoleDef` (fixed, context, dynamic, inherited, collective, with cardinality, distinctness, availability and replacement policy), `ConstraintDef` (hard vs soft), `ObligationDef` with once-per-threshold escalations, `OutcomeGroupDef`, and §25.1 validation (`AT-01`, `AT-02`, `AT-46`, `AT-48`).
- **Runtime, Scheduling, Outbox & Obligations (`omen::domain`, `omen::state`)**: Bounded epochs, history-gap detection (`AT-33`), role resolution with a bounded search that reports `BINDING_SEARCH_LIMIT` and incompleteness (`AT-10`..`12`), deterministic scoring with its terms recorded (`AT-13`; see "How competing candidates are arbitrated"), hard exclusion reservations (`AT-09`), repeat/cooldown limits (`AT-16`, `AT-17`), lifecycle validation (`AT-18`), `AMBIGUOUS_OUTCOME` suspending resolution (`AT-19`), a durable idempotent outbox with attempt numbers and failure policies (fail, retry, resolve, suspend, invalidate; `AT-20`..`25`), deadlines (`AT-26`), obligations & escalation (`AT-27`..`29`), audience disclosure gating (`AT-30`), observer-scoped queries, journal records and traces (`AT-31`), assertion reinterpretation (`AT-32`), zero-time cycle detection on equivalent semantic states (`AT-34`), bounded reachability analysis (`AT-36`), replay (`AT-37`), counterfactual branching (`AT-38`), checkpoint export and restore through `nexus::Checkpoint`, locked to the content pack a checkpoint was made from (`AT-39`, `AT-40`, `AT-47`; `tests/restore.rs`), and the world adapter loop through a NEXUS composition (`AT-43`; `tests/adapter_loop.rs`).
- **Reference Scenario (`omen::scenario`)**: Complete `example:inquiry` graph with all three regression paths (`cooperation succeeds`, `substitute witness succeeds`, `deadline resolves impossible`) verified standalone (`AT-44`).

What goes beyond `SPECIFICATION.md` 1.0 (graph activation triggers, an obligation's deadline disposition and
priority, the configured score, narrative budgets, the continuation token, validation rules, role entity types, traces
in the checkpoint, the bound on event records) is written in `omen_addendum_01.md`, proposed for the owner's approval.
The content schema defaults to version 1 (`load::DEFAULT_CONTENT_SCHEMA_VERSION`, approved `SPECIFICATION.md` 1.0). Version 2 (`load::CONTENT_SCHEMA_VERSION`) comes only from the unapproved `omen_addendum_01.md` and runs as **experimental**: a pack declares it in `schema_version`, and one that omits the version and uses a version 2 part is refused `INCOMPATIBLE_VERSION`. Unknown fields are refused (`INVALID_SCHEMA`) and specified-but-unsupported ones are refused (`UNSUPPORTED`); nothing is silently coerced or dropped.

## Specified and not built

Built since BA-CAR-001 (BA-CAR-002 fix round 1): the `substitute` failure policy, binding scopes (occurrence, arc, instance), graph-permitted partial binding search, configurable late-result dispositions, an archived reference policy, cancellation inputs and `Dispatched` tracking, receipt-store reconciliation on restore, issuer/epoch/revision validation at the public inputs, observer-scoped traces and journals, old-frontier epoch resumption with a recorded restart reason, the section 28 limits and retention (`RetentionLimits`), and property and fault-injection tests.

Built in BA-CAR-002 fix round 2: edge `instance_scope` (instance, graph) and `binding_correlation` (any, latest, same binding key, a specified occurrence), with ambiguous and impossible references refused at validation (`tests/edge_scope.rs`); required outcome groups with `resolution_scope` (instance, arc, graph) and a fallback, `MILESTONE_BLOCKED`, and the `failed` instance state (`tests/milestones.rs`); `core:suspend_obligation` and `core:resume_obligation`, which give the `suspended` obligation state its run-time meaning (`tests/obligation_suspension.rs`); checkpoint format 2 with the declared migration from format 1 (`tests/checkpoint_migration.rs`; see "Checkpoint formats and migrations"); and every lifecycle state asserted through the run time, among them an obligation invalidated by authority, by an effect and by a `resolves` edge, and a suspended occurrence invalidated by its rule, expired at its deadline or cancelled (`tests/lifecycle_states.rs`; `core:dispose_obligation` refuses a disposition the obligation does not permit, `PRECONDITION_FAILED`).

Still specified and not built:

- `Directed` and `Scripted` control policies carry no planner: they are refused `UNSUPPORTED`. (Held back under the old
  rule 3 and D5 until 2026-12-17; decision D11 withdrew that. Spec 13 asks for authored preparatory nodes or a
  registered planner.)

## Pending request records

Spec 16: "An external request shall contain request ID, occurrence ID, attempt number, target adapter, action type,
parameters, binding references, schema version, expected provider revision where applicable, creation tick, deadline,
correlation ID, and status." Both `OmenDomain::read_pending_requests` (`ExternalRequest`) and
`NarrativeRunner::pending_requests` carry all of these fields, beside `instance_id`, `graph_id` and `actor_id` (read at
the top level by NEXUS B6 under NEXUS §14):

- `binding_references`: a list of external entity references (`BindingReference`: `{role_id, provider_id, world_id,
  entity_type, entity_id}`, spec 6), one per bound entity on the occurrence's roles in canonical `role_id` order (or
  the held role and entity on `core:place_hold` / `core:release_hold`); `[]` when no roles are bound.
- `schema_version`: integer (`REQUEST_SCHEMA_VERSION`, currently `1`).
- `expected_provider_revision`: the world provider's committed `Frontier.revision` string (via
  `WorldView::provider_revision`, defaulting to `r<revision>`) on `"world"` requests after an epoch has read a
  frontier, updated to the latest observed revision on retry; `Null` (`None`) on `"host"` and `"disclosure"` requests.

A host reading `NarrativeRunner::pending_requests` sees these three fields added beside the existing keys; existing
fields and NEXUS's `PendingRequest` contract are unchanged, and checkpoints written before these fields were added
restore cleanly with defaults (`[]`, `1`, `None`). See `omen_addendum_01.md` section 13. Tests: `tests/contract.rs`.

## Checkpoint formats and migrations

Spec 27.1, 27.3 and 27.4. A checkpoint is `{ body, checksum }`. The body names `format_version`, `engine_version`,
the domain, the world and the content hash, and holds the canonical state with its hash, the journal, the traces, the
migrations applied (`migrations`; `[]` for a state exported as it ran) and the record schema of its pending requests.

- **Format 2** (`domain::CHECKPOINT_FORMAT_VERSION`) is this release's. **Format 1** (BA-CAR-001 and BA-CAR-002 fix
  round 1) is restored through the one declared migration, `omen:checkpoint:1>2`
  (`domain::registered_checkpoint_migrations()`): it reads the format-1 records with the meaning each field the writer
  left unsaid has (no attempt number, no matched-event sequence, no request binding references, expected provider
  revision or record schema, no obligation priority, no traces), verifies the state against the hash its writer
  recorded, and writes the state again in the canonical form of format 2. Stable ids, terminal outcomes and the
  journal are carried as they are.
- `OmenDomain::migrate_checkpoint(&cp)` returns the checkpoint in the current format, on a copy; the source is never
  modified. `restore_checkpoint` and `validate_checkpoint_compatibility` apply it themselves.
- Refused (`INCOMPATIBLE_VERSION`), with the source and the domain untouched: a format no declared migration starts
  from, and a pending request at a record schema this engine does not read (no request migration is declared; a
  finished request's record is history and is kept). Refused (`INVALID_SCHEMA`): a body that does not match its
  checksum, a state that does not match its hash, and a record whose attempt number or record schema is not one
  (never coerced).
- A definition's hash is over its derived form, so an engine release can change the content hash of unchanged
  content. A host accepts an earlier hash of the same definitions in
  `DomainConfig::archived_references.accepted_content_hashes`; the restored state is then verified under the hash the
  checkpoint was made with.

Tests: `tests/checkpoint_migration.rs` (two of its checkpoints are files the format-1 engine wrote,
`tests/fixtures/checkpoint_format1_inquiry_*.json`, restored with the state hash that engine recorded).

## Conditions the world answers

Spec 9.2 names institutional membership, resource quantity and aggregate count as predicate families. They are the
world's facts and attributes (rule 1), published under the world's own names and asked through the shared query:

- `attr_equals { role, key, value }` asks `EntityAttr { entity_id: <who fills the role>, key }`: an attribute of the
  entity, and anything the world publishes as one (a membership, a holding).
- `fact_equals { key, value }` asks `WorldFact { predicate: key }`: a world fact with no subject (a count, a
  quantity in total, a threshold the world states, such as `example:has_quorum`).
- `knows { observer: role, fact }` asks `ObserverKnows`: what an observer knows.

`ProviderView` maps each to the shared query, so any world answers; `ReferenceNarrativeWorld` answers the same
questions in memory. OMEN compares for equality (and a relationship for "at least") and adds no operator: an ordered
comparison on a quantity or count, a count the narrative computes itself, a fact about the entity bound to a role,
or a condition on the event that matched a trigger would each be a new condition leaf. Spec 9.1 and 9.2 ask for them.
They are specified and not built: the freeze that held them back (the old rule 3, D4) was withdrawn on 2026-12-17 by
decision D11 in `blackaxiom-nexus/ARCHITECTURE.md`. Tests: `tests/world_predicates.rs`.

## Repeat limits per binding

Spec 12.1: "Define a repeat key from the node ID, repeat scope, and configured binding key." A node's repeat policy has
a scope. With the instance scope (the default, and what content written before scopes means) the count is the
node's, as before. With a binding scope it is each entity's:

```json
{"id": "example:interview", "roles": ["example:witness"],
 "repeat": {"scope": "binding", "key_roles": ["example:witness"], "max_count": 1}}
```

- `omen::schema::RepeatScope::Binding { roles }` (`RepeatScope::key` gives the key); `GraphInstance::
  repeat_selected_counts`, `repeat_terminal_counts` and `repeat_last_tick` are kept per key; each `Occurrence`
  carries its `repeat_key`. The node's own `node_*_counts` stay the node's totals.
- At most `max_count` occurrences for one key are in flight at once, whatever count the policy uses ("a once-only
  node shall not produce multiple concurrent occurrences for the same repeat key").
- `explain_candidate` says `exhausted` for the person who would fill the role now. A key role the node does not
  have is refused at validation (`UNKNOWN_REFERENCE`); a binding scope with no `key_roles` is not content.
- A node stopped by its repeat policy is deferred with `REPEAT_EXHAUSTED` (in `EpochResult::deferred`).

Tests: `tests/repeat_binding.rs`.

## A role in data

Spec 11: "A role definition shall specify entity type, minimum and maximum cardinality, selection predicate, ranking
expression, binding scope, distinctness constraints, availability requirements, and replacement policy." The loader
(`omen::load`) reads every one of these a role has in OMEN:

```json
{"id": "example:crew", "entity_type": "individual", "mode": "collective",
 "min_cardinality": 2, "max_cardinality": 3, "distinct_from": ["example:leader"],
 "require_available": true, "replacement_allowed": true}
```

- `mode` is `dynamic` (the default), `fixed` (with `entity`), `context` (with `context_key`), `inherited` (with
  `from_node` and `from_role`: whom the latest occurrence of that node bound to that role) or `collective`. A mode
  the loader does not know is `INVALID_SCHEMA`, never read as `dynamic`.
- Cardinality is one to one unless said; a minimum above the maximum or a maximum of none is refused.
- `distinct_from` holds both ways, for every mode: a fixed, context or inherited role whose entity fills a role it
  must differ from is not bound (`DISTINCT_FROM`). The validator refuses a `distinct_from` role, or an inherited
  role's node or role, that the graph does not have (`UNKNOWN_REFERENCE`).
- `require_available` and `replacement_allowed` are `true` unless the data says `false`. When an entity bound to a
  role no longer meets it, a role that allows replacement is bound again and the replacement is recorded in the
  binding's history with the cause `BINDING_NO_LONGER_HELD` (`omen::REBOUND_UNAVAILABLE`); a role that forbids it
  is left unbound and its nodes are deferred. `core:replace_binding` on such a role is `NOT_AUTHORISED`.

The selection predicate and ranking expression are a decision message (below) and not yet content. Tests:
`tests/loader.rs`.

## A node's timeout and invalidation

Spec 8 gives a node a `timeout` ("Logical deadline and permitted disposition") and an `invalidation` ("Condition
expression and applicable lifecycle states"); spec 12 and 12.2 say what they do. In data:

```json
{"id": "example:ask", "timeout_ticks": 3, "timeout_after_event": "example:alarm", "timeout_outcome": "gave_up",
 "invalidation": {"when": {"op": "fact_equals", "key": "example:called_off", "value": true}, "states": ["active"]}}
```

- `timeout_ticks` (positive) counts from the occurrence's selection, which is also its activation (an occurrence is
  active in the epoch that selects it), or from the first `timeout_after_event` committed at or after its selection;
  until that event there is no deadline. Its requests carry the deadline.
- At the first epoch at or after the deadline the occurrence is `expired`: with `timeout_outcome` (one of the node's
  outcomes, checked at validation) and that outcome's effects, or with no outcome. Its exclusion keys are released
  and its open requests expire with it (`node.expired`, with the deadline and the outcome). An input committed at the
  deadline's frontier before the epoch comes first (spec 12.2's default precedence; AT-26).
- `invalidation` is read in every epoch for each occurrence in one of its `states` (`selected`, `active`,
  `suspended`; all three when none are named). Only a true condition invalidates: the occurrence is `invalidated`, its
  keys are released and its open requests become `cancel_requested` (`node.invalidated`, with the condition's leaves).
  The narrative runner does not list a `cancel_requested` request for sending; `read_pending_requests` still shows it.
- A result that arrives for an expired or invalidated occurrence is recorded (`request.late_result`) and changes
  nothing else (AT-25).

Tests: `tests/node_lifecycle.rs`.

## Edges

Spec 10: "Evaluate dependency edges as conditions. Process effect edges once for each matching committed source
occurrence and edge ID. Record their idempotency keys." An edge is `{"id", "kind", "source", "target",
"source_outcome", "token", "urgency_delta", "status"}`; `source_outcome`, when given, must be an outcome of the source.

| Kind | What it does |
|---|---|
| `requires` | The target is `DEPENDENCY_BLOCKED` until the source is resolved with the outcome named. |
| `enables` | The target is `DEPENDENCY_BLOCKED` until each activation gate its `enables` edges name (`token`, or the target's id) has one source committed with the outcome named. |
| `excludes` | Both ends reserve the key `edge:<instance>:<edge>` while in flight, so they never run at once; once the source has achieved the outcome named, the target is not started (`EXCLUDED_BY_EDGE: <edge>`). Mutual exclusion is an edge each way. |
| `invalidates` | The target's open occurrences are `invalidated` (`node.invalidated` with the edge). |
| `suspends` | The token (`token`, or the target's id) is put on the target: its active occurrences are `suspended` and it starts none (`SUSPENDED: <tokens>`). Tokens are independent. |
| `resumes` | The token is taken off; an occurrence with no token left is active again and takes a result that came while it was suspended. |
| `escalates` | `urgency_delta` is added to the target's urgency. |
| `resolves` | The oldest open obligation named by `token` is disposed of with the source outcome (which it must permit) and `status` (a terminal obligation status, `fulfilled` by default), with the edge as its cause. |
| `recontextualizes` | With a `token`, a new assertion of that proposition supersedes the one the target's latest occurrence established, which is kept, inactive; with none, the source's own outcome is the new interpretation and the edge records the link. Either way the record names the target's event. |

An effect edge acts once for each source occurrence: its key `edge id|occurrence id` is kept in the instance's
`processed_edge_keys` (checkpointed), and each action is journaled as `edge.processed` with the outcome's event as its
cause. Tests: `tests/edges.rs`.

## Who fills a role is a decision message

Spec 11 asks a role for a selection predicate and a ranking expression. Neither is built as content yet: the run-time
does not rank. Until 2026-12-17 that was by the old rule 3 and decision D5; decision D11 withdrew the prohibition and
kept the decision point, so the predicate and the ranking can be built as the reference answer behind it.
`omen::decision` is the point where the choice is made:

- `DecisionRequest::FillRole { instance_id, node_id, role_id, tick, candidates, rejected }`: the eligible entities
  in stable id order (`candidates`; the first is the fixed-order default) and the other entities of the role's type,
  each with its reason (`rejected`: `UNAVAILABLE`, `AVAILABILITY_UNKNOWN`, `DISTINCT_FROM`,
  `REQUIRED_FACT_NOT_KNOWN`).
- `DecisionAnswer::Choose(i)` or `Decline`; `default_answer()` is the first candidate, else nothing. A `Choose`
  beyond the candidates counts as a decline. A role with several places (collective) is asked once per place.
- `OmenDomain::set_decision_point(point)` takes any `impl DecisionPoint` (a closure works); `take_decision_point()`
  removes it; with none, the id order stands. `explain_candidate` never asks it (a query puts no choice to the
  host, AT-41) and shows the alternatives.
- The selection trace (`explain_selection(..).roles`) and the candidate explanation (`explain_candidate(..).roles`)
  hold a `RoleChoice` per dynamic role: the candidates, the rejected and why, who was taken, and whose word
  (`FIXED_ORDER` or `HOST`). `EpochResult.deferred` says why each node was not selected (see "Why a candidate was
  not selected").
- A clone of a domain (a counterfactual branch, AT-38) has no decision point.

No score formula and no policy language. Tests: `tests/role_choice.rs`.

## Starting a graph instance with a context

Spec 7.2, 22.1: a graph instance is created from a definition and a context, and graph instantiation is one of the
required input types. `core:instantiate_graph` is in `omen::vocabulary::InputType` (parameters: `graph_id`,
`context`), so a host, an intent through `nexus::Provider::submit` or the composition's `NarrativeRunner` can start
an instance with the values its context roles read:

```json
{"command_id": "host:start:1", "type": "core:instantiate_graph",
 "payload": {"graph_id": "example:inquiry", "context": {"reviewer_id": "person:reviewer"}}}
```

The receipt's message is the instance id. `OmenDomain::instantiate_graph` is the same door under the same command
id and payload: replaying either returns the one receipt (AT-21), and a different payload under the same id is
`DUPLICATE_CONFLICT` (AT-22). Tests: `tests/input_envelope.rs`.

## A role that holds whoever fills it

Spec 11.2: a narrative reservation protects a role, not a world entity; "use the provider's authorized reservation
operation when a world resource must remain available". A role can now ask for that:

```json
{"id": "example:witness", "mode": "fixed", "entity": "person:a",
 "hold": {"refuses": ["core:deactivate_individual"], "reason": "must testify"}}
```

- When the role is first bound, the domain puts a world request in its outbox: `core:place_hold` with the entity,
  the holder `omen:<instance>`, what is refused and the reason.
- When the graph resolves, it asks for `core:release_hold`.
- `core:replace_binding` moves the hold: released from whoever left the role, placed on whoever has it now.
- Each is asked once. The world's answer is recorded as a `hold.result` event and resolves no occurrence.
- `OmenDomain::holds` lists the holds the domain has asked for; they are in `canonical_state` when there are any.

The domain only asks. The world provider decides and enforces (EDICT's entity holds). Tests: `tests/role_holds.rs`,
against the reference world. No test in this tree puts an OMEN hold to EDICT: the one that did was
`blackaxiom-link/tests/narrative.rs`, and link is deleted on `vision`.

## Templates the world starts

A graph definition can declare what starts an instance of it (spec 7.2, 9.3, 12.1). No controller written for the
template takes part: the domain evaluates the declarations in every epoch, before it puts the epoch's events to
the instances.

```json
"activation_triggers": [
  {"id": "example:on_theft", "event_type": "example:theft_committed",
   "condition": {"op": "fact_equals", "key": "example:peace_broken", "value": true},
   "context_map": {"suspect": "$subject", "accuser": "$actor", "place": "location", "report": "$event_id"},
   "dedup_key": ["suspect"], "max_instances": 5, "cooldown_ticks": 0, "priority": 3}
]
```

- `event_type`: a committed world event of this type fires the trigger. With no `event_type` the trigger is on its
  `condition` alone, and what fires it is the condition becoming true: once, not again in every epoch it stays
  true, and again when it has been false and is true once more.
- `context_map` fills the new instance's context from the event: `$subject` (its first subject), `$actor`,
  `$event_id`, or a payload field by name. Context roles are bound from it.
- A firing is refused, in this order, when: the event already started an instance for this trigger
  (`DUPLICATE_EVENT`); the `condition` is not true (`ELIGIBILITY_FALSE`, `ELIGIBILITY_UNKNOWN`); a context role
  has no entity in the context, or its entity is one the world says is not of the role's type, unavailable, lacks the role's required
  fact or is not distinct from another role's (`ROLE_CONSTRAINT: ..`); the trigger has started `max_instances` for this `dedup_key`
  (`TRIGGER_REPEAT_EXHAUSTED`); its last start for the key was less than `cooldown_ticks` ago
  (`TRIGGER_COOLDOWN`); or the epoch's budget is spent (`BUDGET_EXHAUSTED`).
- Firings are taken by descending `priority`, then graph, trigger and event order. One the budget refuses is kept
  and made by a later epoch (the epoch says `work_limit_reached`); it is in the checkpoint. An instance receives
  the event that started it, whichever epoch starts it.
- `OmenDomain::activation_trace()` and `explain_activation(graph)` give each decision once: the tick, the trigger,
  the event, the context, the key, and `ACTIVATED` with the instance or the reason for the refusal. The trace is
  carried in the checkpoint, so a loaded game explains the decisions made before the save.
- A fixed or context role binds only an entity the world says is of its `entity_type`
  (`WorldView::entity_type_answer`, an `EntityTypeAnswer`). By default the world's list of the entities of the type
  answers it, so an entity of a type the world lists none of is refused like one of another type. A world that cannot
  say (a failed read) binds nothing; only a world that declares it keeps no entity types (`NotAnswered`; over NEXUS, a
  provider that answers the `entities_of_type` query `UNSUPPORTED`) leaves the role to availability and eligibility.
  A trigger refuses with `ROLE_CONSTRAINT`; an instance a host started with such an entity leaves the role unbound and
  the node `BINDING_UNAVAILABLE`. See `omen_addendum_01.md` section 8.

Tests: `tests/graph_triggers.rs`, `tests/contract.rs`.

## A condition on an event in a context

`event_occurred` and `event_within` ask whether an event of a type was seen at all. `event_matched` asks for an
event the instance has a record of, by its type, its context and its payload (spec 9.3: "For a historical event
trigger, store the event ID and consumption scope"):

```json
{"op": "event_matched", "event_type": "example:report_found", "scope": "role", "role": "example:witness",
 "payload_equals": {"severity": "high"}}
```

- `scope` is `global` (any event of the type; the default), `instance` (an event about this instance: its id, or
  an entity its context names) or `role` (an event about the entity `role` is bound to in this instance).
- An event is about an entity that is its actor, one of its subjects, or named by its payload's `subject`,
  `actor`, `target` or `entity`.
- `payload_equals` asks each field named to have the value given.

The loader takes this one spelling: `event_occurred` takes no scope, role or payload, and `role` is named for the
`role` scope and no other. Tests: `tests/event_context.rs`.

## Which instances an event reaches

Spec 9.3: "Index predicates by dependencies. On a committed event, mark affected expressions dirty." A domain puts
a committed world event to the instances whose conditions it can reach and evaluates again only the candidates that
are stale: those an event reached, those of an instance whose own state changed, those left eligible and unselected,
and those that read the world, the clock or a choice (evaluated every round, since a provider gives no dependency
information for them). `DomainConfig::indexed_routing = false` takes the reference full scan instead: every event
to every instance, every node of every running instance in every round. Both leave the same state, journal and
selections (AT-06). The index is derived: it is in no checkpoint and no state hash, and a restore builds it again.

What an event leaves in an instance: its type, always (`seen_event_types`); its tick, for a type a condition names
without a context (`event_last_tick`); a record (`matched_events`), when an `event_matched` condition of the graph
could ever be satisfied by it. An instance-scoped condition keeps events about the instance (its id, or an entity its
context names). A role-scoped one keeps every event of its type, unless the role is fixed or from the context and
forbids replacement, when only events about its one entity are kept. An event published again under its id is kept
once. An event is kept only if the instance has no record yet that its conditions cannot tell it from (the same
type, actor, subjects, and values of the payload fields its conditions read or that name an entity). Events of a kept
kind that a consuming condition could still take are each pending work (AT-07), and they are not kept one by one:
the instance keeps the earliest in full and counts the rest, which stay in the world's journal
(`GraphInstance::paged_events`, a `PagedRun` per kind: `next`, `count`, `last_sequence`). When a selection takes the
earliest, the one after it is read back from the world's journal (`events_page_since`) before the selection changes
anything; each is taken once, in the world's order, with its own id as the selection's cause. A world that no longer
holds it stops the epoch with `EpochResult::history_gap` and the candidate left eligible (`HISTORY_GAP: ..`), and the
selection is made once the world has it again (spec 20). Consuming conditions take the earliest matching event by its
world sequence (`MatchedEvent::sequence`). So an instance's history is bounded by what its conditions can tell apart,
whether or not a consuming condition ever takes what it could (spec 9.3, 28; `tests/consumption.rs`). The records of
events that were taken, and their ids under each consumption scope, are kept, as the occurrences they caused are.
`OmenDomain::last_epoch_work()` says what the last epoch examined. Tests: `tests/routing_cases.rs`,
`tests/routing_perf.rs`, `tests/event_context.rs`; the section 28 measurement and its budget are in
`audit/ba-car-001/BUDGETS.md` ("OM-03.T3", with the 10,000-tick runs of fix rounds 1 and 2).

## How competing candidates are arbitrated

Spec 15.2. In each round the candidates of every running instance are ranked by descending score, then instance
id, then node id, and examined in that order within the epoch's budget (the smaller of the budget the host offers
and `DomainConfig::max_occurrences_per_epoch`). The score is the reference score of spec 15.1 with the weights,
bounds and overflow rule of `DomainConfig::score` (`ScorePolicy`): `base_priority + urgency_adjustment +
obligation_adjustment + context_adjustment + age_adjustment - recurrence_penalty - cost_penalty` (`ScoreTerms`),
each term its input times its weight: the node's priority; what obligation escalation steps, edges and effects
have added for the node; the priorities of the instance's open obligations the node can dispose of (an obligation's
`priority` in its data); minus the penalties of the soft constraints that hold; the logical ticks the candidate has
waited, at most `max_age_ticks` (repeated epochs at one tick do not age it); the node's earlier selections in the
instance (weight 10 by default); the node's cost. Every term lies in `-term_limit..=term_limit`; one outside is
clamped or the candidate refused with `SCORE_OVERFLOW`, as configured. The default policy has no age term.
Narrative budgets (`DomainConfig::budgets`: a scope of domain, graph or instance, a capacity in occurrences or cost,
a replenishment period in ticks) leave a candidate they have too little left for as `BUDGET_EXHAUSTED: <id>`; it
stays eligible and is selected when its period is replenished, and not by another epoch at the same tick. An exclusion key has one owner: a candidate whose key is held, by an earlier occurrence or by a
candidate ranked above it in the round, is left as `EXCLUSION_RESERVED` whatever its score, stays eligible, and is
selected when the key is released. An obligation enters through its escalation steps (urgency on a node, a gate)
and its deadline (see "What an obligation's deadline does").

The trace says why. `explain_selection(occurrence)` gives the selection's score, the round's `ranking` (each
candidate with its score and terms), the keys it `reserved`, how much of the budget was used before it
(`budget_used`), what it spent of each narrative budget (`budgets`) and the nodes the round did not make
candidates. The selection traces are carried in the checkpoint. `explain_candidate(instance, node, world)` gives
the node's status now: `exhausted`, `blocked` (`DEPENDENCY_BLOCKED`, a false eligibility, or a hard constraint's
reason code), `unavailable`, `unknown`, `deferred` (`EXCLUSION_RESERVED`, with `exclusion_owners`: each held key
and the occurrence that holds it) or `eligible`. What an outcome would change in the world is a request in the
outbox: the narrative holds it true only when the world's answer says so. Tests: `tests/arbitration.rs`,
`tests/deferral.rs`.

## Why a candidate was not selected

Spec 15.2 step 8: "Record deferred candidates and the exact reason for deferral." `EpochResult::deferred` lists
every node of every running instance that the epoch left unselected, as `(instance, node, reason)` in instance and
node order, with the reason at the epoch's frontier:

| Reason | The node was left because |
|---|---|
| `REPEAT_EXHAUSTED` | its repeat limit or cooldown allows no further occurrence now |
| `DEPENDENCY_BLOCKED` | a `requires` edge is not satisfied |
| `BINDING_UNAVAILABLE: ..` | a role could not be filled; the text says which and why |
| `ELIGIBILITY_FALSE`, `ELIGIBILITY_UNKNOWN` | its eligibility is false, or the world cannot answer it |
| a constraint's `reason_code` | a hard constraint forbids it |
| `EXCLUSION_RESERVED` | another occurrence holds one of its exclusion keys |
| `BUDGET_EXHAUSTED: <id>` | a narrative budget it counts against has too little left in its period |
| `SCORE_OVERFLOW: ..` | a term of its score is outside the configured range and the policy rejects overflow |
| `WORK_LIMIT_REACHED` | it could have been selected and the epoch's limit was reached |

A suspended instance and one that has ended have no candidates and are not listed. `work_limit_reached` is true
exactly when a candidate was left as `WORK_LIMIT_REACHED` (spec 19.2: "When a limit is reached, return
`WORK_LIMIT_REACHED` and preserve pending work"): it is selected in a later epoch with no new event, and the epoch
returns a continuation token (`EpochResult::continuation`, in the state and the checkpoint). The next call at the same
frontier resumes the work (`epoch.resumed`); one at a newer frontier restarts it there and records the restart with
both frontiers (`epoch.restarted`; spec 20). When the limit
stops an epoch, the candidates its last selection may have changed are evaluated once more without being selected,
so the reasons are those of this frontier; no role choice is put to the host for them. The narrative runner's
result (`nexus::NarrativeRunner::run_epoch`) carries the list as `deferred` by default and `code: "WORK_LIMIT_REACHED"` when
the limit was reached, as it carries `code: "HISTORY_GAP"` for a gap in the world's events. Tests:
`tests/deferral.rs`, `tests/contract.rs`.

If the game only needs work status, call `domain.set_report_deferred(false)` before stepping. This skips
building the observer-filtered list on each runner call, including quiet ticks with many dormant nodes.
The report omits the key entirely. Work limits, continuation, history and `process_epoch` retain their usual
meaning and detail. Call `domain.set_report_deferred(true)` to resume detailed reports for the current observer.
A checkpoint leaves the receiving domain's reporting preference intact. Set it again when creating a new domain.
For replay that compares complete reports, capture `domain.reports_deferred()` and replay any changes to it.

## What an obligation's deadline does

Spec 17: "An expired deadline shall trigger escalation or a declared disposition; it shall not silently close an
obligation." An obligation is due `deadline_ticks` after it opens. In the first epoch at or after that tick, while
it is still open:

- the escalation steps due by then have been applied (a step whose `after_ticks` equals `deadline_ticks` is what
  the deadline escalates to: an urgency on a node, a gate);
- the journal records `obligation.deadline_expired` once, with the obligation, its deadline tick, the escalation
  steps applied so far and the disposition taken, if any; the obligation record keeps the tick
  (`deadline_expired_tick`);
- if the definition declares what the deadline disposes of it with, the obligation takes that disposition and its
  terminal state, and `obligation.disposed` names the deadline event as its cause:

  ```json
  {"id": "example:debt", "open_on": "example:lend", "permitted_dispositions": ["repaid", "lapsed"],
   "deadline_ticks": 3, "deadline_disposition": {"disposition": "lapsed", "status": "broken"}}
  ```

  The disposition must be one the obligation permits and the status one that ends it (`fulfilled`, `broken`,
  `waived`, `invalidated`); in code the declaration is `GraphDef::deadline_dispositions`, by obligation id;
- otherwise the obligation stays open, and a graph that requires its closure does not complete, until a node's
  outcome or `core:dispose_obligation` disposes of it. The validator reports such an obligation, whose deadline
  neither a declared disposition nor an escalation step due by then answers, as `NOTHING_DECLARED`: a warning by
  default, an error when `DomainConfig::validation` (`ValidationRules`) says so, and then the content is refused.

Tests: `tests/obligation_deadline.rs`.

## The shared vocabulary

NEXUS specification 15: "Cross-reference validation shall use exported schemas, not engine-private records." OMEN
says which names are its own, lists the shared names a content pack uses, and can check them against a
`nexus::Vocabulary`. It needs no vocabulary to load or run a pack.

- `omen::builtin_vocabulary()` returns the names OMEN defines, owner `omen:core`: the inputs a domain accepts and
  `core:disclose` (`action`, with their parameters), the types of event in the narrative journal (`event`, with
  the fields each carries) and `public` (`observer_policy`). `to_file("omen:core", omen::vocabulary::VERSION)`
  writes them as a symbol file any program can read. The domain takes these names from the same catalog
  (`omen::vocabulary::InputType`, `JournalEventType`).
- `ContentPack::references()` and `GraphDef::references()` list every use of a shared name, with its kind and
  where it is used:

  | Where (`at`) | What is listed |
  |---|---|
  | `graphs/<graph>` | the completion condition's names |
  | `graphs/<graph>/roles/<role>` | `entity_type`; `required_fact` as a `predicate`; what a hold refuses, and `core:place_hold` and `core:release_hold`, as `action`s |
  | `graphs/<graph>/nodes/<node>` | the names in its conditions; the `action` of each world request and host task; `core:disclose` for a disclosure; `visibility_policy` as an `observer_policy` |
  | `graphs/<graph>/constraints/<constraint>` | the condition's names |

  A condition names `event`s (`event_occurred`, `event_within`), `predicate`s (`fact_equals`, `knows`),
  `relationship`s (`relationship_at_least`) and `attribute`s (`attr_equals`).
- `ContentPack::check_vocabulary(&vocabulary)` and `omen::load::content_pack_checked(&data, &vocabulary)` fail
  with `UNKNOWN_REFERENCE` when a use names nothing. The details are
  `{"pack_id": .., "unresolved": [{"kind": .., "id": .., "at": ..}, ..]}`. Only the vocabulary given is consulted:
  add the built-in names to it for OMEN's own to resolve.

Not listed, because they are not shared symbols: the narrative's own names (graphs, arcs, roles, nodes, outcomes,
edges, gates, obligations, dispositions, assertions), the identifiers of entities and audiences, references to
content the host owns, and the parameters passed with a request. The pack's `required_capabilities` are provider
capabilities of the protocol (`nexus::cap`), a different thing from the `capability` kind of symbol, and are not
listed either. Tests: `tests/vocabulary.rs`.
