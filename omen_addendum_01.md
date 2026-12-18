# OMEN (CNG) specification addendum 01

**Status:** proposed, for the project owner's approval. Written in BA-CAR-001 fix round 1 (fix-omen, 2026-12-10)
because the code had gone past `SPECIFICATION.md` 1.0 in public shapes the specification does not have (GEN-06:
"Update the public contracts, specifications, schema versions, migration rules and documentation when the correction
changes them"). Until the owner approves it, `SPECIFICATION.md` governs; where this addendum and the specification
disagree, the disagreement is listed in section 12 and is the owner's to settle.

**Content schema versions:**
- **Version 1 (`omen::load::DEFAULT_CONTENT_SCHEMA_VERSION` = 1, normative default):** the graph document of approved
  `SPECIFICATION.md` 1.0 (plus the concrete JSON encodings of 1.0 requirements documented in section 14 below). A pack
  that omits `schema_version` is read as version 1.
- **Version 2 (`omen::load::CONTENT_SCHEMA_VERSION` = 2, experimental):** adds sections 1 to 3 below
  (`activation_triggers`, `obligation.deadline_disposition`, `obligation.priority`). Because this addendum is proposed
  and not yet owner-approved, version 2 runs explicitly as **experimental** (`ContentPack::is_experimental() == true`).
  A pack that omits `schema_version` or declares version 1 and uses a version-2-only part, or declares a version this
  loader does not know, is refused as `INCOMPATIBLE_VERSION` (`tests/loader.rs`). No migration is needed from version 1
  to version 2: every valid version 1 pack runs with identical semantics under version 2.

**Checkpoint format:** 2 (`omen::CHECKPOINT_FORMAT_VERSION`), with the optional body field of section 9; format 1 is
restored through the declared migration of section 15.

Sections 1 to 3 change the content schema (spec 7.1, 17). Sections 4 to 11 and 13 are configuration, run-time behaviour
and records within what the specification requires, made concrete; each names the sentence it implements.

## 1. Graph activation triggers (amends 7.1, 7.2; OM-01)

A graph definition may declare what starts an instance of it, so that a permitted state change starts an applicable
template without a controller written for the template.

```json
"activation_triggers": [
  {"id": "example:on_theft", "event_type": "example:theft_committed",
   "condition": {"op": "fact_equals", "key": "example:peace_broken", "value": true},
   "context_map": {"suspect": "$subject", "accuser": "$actor", "place": "location", "report": "$event_id"},
   "dedup_key": ["suspect"], "max_instances": 5, "cooldown_ticks": 0, "priority": 3}
]
```

- `event_type` names the committed world event that fires the trigger; with none, the trigger fires when its
  `condition` becomes true (once, and again only after it has been false). A trigger declares one or the other or
  both.
- `context_map` fills the instance's context (spec 7.2 "context parameters") from the event: `$subject`, `$actor`,
  `$event_id` or a payload field.
- A firing is refused, in this order, with the reason in the activation trace: `DUPLICATE_EVENT` (the event already
  started an instance for this trigger), `ELIGIBILITY_FALSE` or `ELIGIBILITY_UNKNOWN` (the condition; spec 9.1),
  `ROLE_CONSTRAINT: ..` (a context role's entity is missing, of the wrong entity type, unavailable, lacks its required
  fact, or is not distinct; spec 11), `TRIGGER_REPEAT_EXHAUSTED` (`max_instances` for the `dedup_key`; spec 12.1),
  `TRIGGER_COOLDOWN` (spec 12.1), `BUDGET_EXHAUSTED` (the epoch's limit; spec 19.2). A firing the limit refuses is
  kept and made by a later epoch.
- Firings are taken by descending `priority`, then graph id, trigger id and event sequence.
- `explain_activation(graph)` and `activation_trace()` give each decision once (tick, trigger, event, context, key,
  `ACTIVATED` with the instance or the reason). The trace is carried in the checkpoint (section 9).

**Ownership.** Which template applies to a state change is declared content, evaluated by OMEN. A host that wants to
decide it instead declares no triggers and calls `instantiate_graph` (rule 1: every part optional). This is the
reading of D9 for OM-01; `BA-CAR-001-decisions.md` 5.2 ("Does OMEN itself start a graph? No.") says the opposite and
is listed in section 12. The settlement test `tests/developments.rs ::
a_host_starts_a_graph_with_its_context_when_the_world_changes` agrees with this section since settlement `d5aed4d`.

## 2. An obligation's deadline disposition (amends 17)

An obligation definition may declare what its deadline disposes of it with (spec 17: "An expired deadline shall
trigger escalation or a declared disposition"):

```json
{"id": "example:debt", "open_on": "example:lend", "permitted_dispositions": ["repaid", "lapsed"],
 "deadline_ticks": 3, "deadline_disposition": {"disposition": "lapsed", "status": "broken"}}
```

The disposition is one the obligation permits and the status one that ends it. At the deadline the journal records
`obligation.deadline_expired` once, and the obligation takes the declared disposition with the deadline event as its
cause. In code: `GraphDef::deadline_dispositions`, by obligation id.

## 3. An obligation's priority (amends 17, 15.1)

Spec 17 lists `priority` among an obligation's contents; the graph document names it `priority` on the obligation
(an integer, zero when absent). An obligation record takes it when it opens. It enters the score as
`obligation_adjustment` (section 4). In code: `GraphDef::obligation_priorities` and `ObligationRecord::priority`.

## 4. The configured score (15.1)

`DomainConfig::score` (`ScorePolicy`) configures the reference score of spec 15.1: a weight for each of the seven
terms; `obligation_adjustment` is the sum of the priorities of the instance's open obligations the node can dispose of
(an outcome or start effect `dispose_obligation`, or a `resolves` edge from it); `age_adjustment` is the logical ticks
the candidate has waited since it was first found a candidate without being selected, at most `max_age_ticks` (spec
15.2: "Age adjustment shall be bounded"; repeated epochs at one tick do not age it); `recurrence_penalty` counts the
node's earlier selections in the instance. Every term lies in `-term_limit..=term_limit` (at most `i64::MAX / 8`); one
outside it is clamped, or the candidate is refused with `SCORE_OVERFLOW: <term> ..`, as `overflow` says (default
reject, spec 6: "Reject numeric overflow"). The default policy is the score before it was configurable (weights 1,
recurrence 10, age weight 0). The trace records the seven terms.

## 5. Narrative budgets (15.2)

`DomainConfig::budgets` holds narrative budgets: an id, a scope (`Domain`, `Graph(id)` or `Instance`, one account each),
a capacity, a unit (`Occurrences` or the node's `Cost`) and a replenishment period in logical ticks (periods start at
tick 0; `0` is one period never replenished). A candidate an account has too little left for is left with
`BUDGET_EXHAUSTED: <id>` and stays eligible. A second epoch at one tick, or a later one in the same period, replenishes
nothing. The accounts are in the state and the checkpoint. A selection's trace lists what it spent (`budgets`).
`max_occurrences_per_epoch` stays the epoch's own work limit (spec 19.2).

## 6. The continuation token (19.1, 20, 27.1)

When the epoch's limit leaves work, `EpochResult::continuation` and `OmenDomain::continuation()` give a deterministic
token (`continuation:<tick>:<world revision>:<world cursor>:<narrative revision>`), kept in the state and the
checkpoint. The next call at the same frontier resumes the epoch and journals `epoch.resumed`. A call at a newer
frontier cannot evaluate at the old one (the provider's snapshot is gone), so it restarts the unfinished evaluation
there and journals `epoch.restarted` with both frontiers (spec 20: "If the snapshot expires, restart the uncommitted
evaluation at a new frontier and record the restart"). The work is kept either way.

## 7. Validation rules (25.1)

`ValidationRules` (`DomainConfig::validation`, `validate_content_with`) classify the validator's non-fatal codes as
`error`, `warning` or `info`. `NOTHING_DECLARED` (default `warning`): an obligation whose deadline neither a declared
deadline disposition nor an escalation step due by then answers (spec 17; 25.1 step 9). A code configured as an error
makes the content invalid.

## 8. Role entity types (11, 11.1)

A fixed or context role binds an entity only when the world says it is of the role's `entity_type` (11.1 step 4), or
when the world declares that it does not answer for types. `WorldView::entity_type_answer(entity, type)` returns an
`EntityTypeAnswer`:

| Answer | Meaning | The role |
|---|---|---|
| `Of` | The entity is of the type. | binds |
| `NotOf` | The world holds it as another type, or holds no entity of the type. | refuses: `.. is of the wrong entity type; the role takes <type>` |
| `CannotSay` | The world answers for types and cannot say now (a read failed). | refuses: `.. is of an entity type the world cannot say; the role takes <type>` (spec 9.1: "An unknown value shall not authorize a selection") |
| `NotAnswered` | The world declares that it keeps no entity types (spec 20: "Use structured capability declarations for optional operations"; rule 1). | the type refuses nothing; availability and eligibility still apply |

The default answer reads `entities_of_type(type)` as the world's whole list of the entities of that type: listed is
`Of`, anything else `NotOf`, including an empty list. Over NEXUS (`ProviderView`) the shared `entities_of_type` query
answers it the same way; a provider that answers that query `UNSUPPORTED` declares `NotAnswered`, and any other failed
read is `CannotSay`. A trigger refuses with `ROLE_CONSTRAINT: context role <r> entity <e> ..`; an instance a host
started leaves the role unbound and its nodes wait with `BINDING_UNAVAILABLE: <fixed|context> role <r> entity <e> ..`
(`tests/graph_triggers.rs`, `tests/contract.rs`). An inherited role whose source role may bind outside its own cardinality is a validation error at
the inherited role (25.1 step 3).

## 9. Traces in the checkpoint (23, 27.1)

The checkpoint body carries `traces: {selection: {occurrence: trace}, activation: [decision]}` beside the journal,
outside the state hash (they are diagnostics; spec 6). A restore restores them. A body without it restores with no
traces.

## 10. The bound on event records (9.3, 28)

An instance keeps one record of each kind of world event its conditions can tell apart: the same type, actor and
subjects, and the same values of the payload fields its `event_matched` conditions read and of those that name an
entity. Events of a kind it keeps a record of that a consuming `event_matched` condition could take (each authorizes a
selection of its own) are left in the world's journal: the instance keeps the earliest of them in full and counts the
rest, up to the latest one's world sequence (`GraphInstance::paged_events`: kind -> `PagedRun { next, count,
last_sequence }`, in the checkpoint and the state hash, written only when not empty). A selection that takes the
earliest first reads the one after it back from the world's journal; a journal that no longer holds it stops the epoch
(`EpochResult::history_gap`, the candidate left eligible with `HISTORY_GAP: ..`; spec 20) and the selection is made when
the world has it again. A consuming condition takes the earliest matching event by its world sequence
(`MatchedEvent::sequence`, in the checkpoint; 0 in a record restored from a checkpoint written before it, which then
comes first in the order recorded). Every such event is taken once, in the world's order, with its own id, as if each
had been kept. This bounds an instance's records by what its conditions can tell apart whether or not a consuming
condition ever takes what it could (spec 28: "Bound memory use with paged journal storage and indexes"). It requires
the world to keep the events a consuming condition has still to take until they are taken (spec 27.2: "The provider
checkpoint shall include all committed world events consumed by the CNG"). Measured in `audit/ba-car-001/BUDGETS.md`
("OM-03.T3, fix round 1" and "fix round 2"; `tests/routing_perf.rs ::
the_section_28_workload_with_a_consuming_condition_never_selected_stays_bounded_to_10000_ticks`). The records of
events that were taken, and their ids under each consumption scope (spec 9.3: "store the event ID and consumption
scope"), are kept, as are the occurrences they caused.

## 11. New journal records

`epoch.resumed` (`token`) and `epoch.restarted` (`token`, `from_tick`, `from_revision`, `from_cursor`, `to_tick`,
`to_revision`, `to_cursor`), written under the domain's id; in `omen::builtin_vocabulary()`.

## 11A. Names and encodings added in BA-CAR-002 fix round 2

All of them are concrete forms of `SPECIFICATION.md` 1.0 requirements, accepted in schema version 1 packs, and are the
owner's to ratify with section 14:

- Inputs `core:suspend_obligation` and `core:resume_obligation` (`{instance_id, obligation_def_id}`): specification 22.1
  ("Required input types include ... suspension, resumption ...") applied to an obligation, and 17 ("Obligation states:
  `open`, `suspended`, `fulfilled`, `broken`, `waived`, `invalidated`"). While an obligation is suspended its deadline
  and escalations wait (they are read for open obligations), a node may wait on the state (`obligation_is`), authority
  may still dispose of it, and a graph does not complete while it is suspended.
- Journal events `graph.failed` (`graph_id`, `reason`; specification 7.2 instance state `failed`),
  `graph.milestone_blocked` (`group_id`, `code` `MILESTONE_BLOCKED`, `count`, `min_count`, `max_count`, `arc_id`,
  `fallback`; specification 13), `obligation.suspended` and `obligation.resumed` (`obligation_id`).
- `edge.instance_scope`: `"instance"` (the default: the two nodes are read and act within one instance) or `"graph"` (a
  declared shared scope, AT-42: a source occurrence in any instance of the graph acts on, or is read by, the target in
  every instance; an `excludes` edge's key is one key for them all).
- `edge.binding_correlation`: `"any"`, `"latest"`, `"same_binding_key"` (with `{"kind": "same_binding_key", "roles": [..]}`
  to name the roles; none named: every role both nodes have) or `{"kind": "occurrence", "ordinal": n}`. A dependency
  edge (`requires`, `enables`, `excludes`) chooses the source occurrences it reads; an effect edge chooses the target
  occurrences it acts on (an edge with no correlation holds the target node whole). An edge between two nodes that
  repeat with no correlation is `AMBIGUOUS_REFERENCE`; a role both nodes do not have, or an occurrence that cannot
  exist, is `UNKNOWN_REFERENCE`; a correlation on an `escalates` or `resolves` edge is `INVALID_SCHEMA`.
- `outcome_group.resolution_scope`: `"instance"` (the default), `"arc"` (each arc a member node belongs to must be in
  range) or `"graph"` (the outcomes of every instance of the graph).
- `outcome_group.fallback`: `"record"` (the default: `MILESTONE_BLOCKED` is recorded and the instance runs on), `"fail"`
  (the instance fails: its open occurrences are invalidated, their requests are asked to cancel) or `{"set_gate": <gate>}`
  (the gate is activated so authored fallback nodes take over). A group is blocked when it has more outcomes than its
  maximum, or fewer than its minimum and no member can still end with one.

## 12. Disagreements for the owner

1. Section 1 against `BA-CAR-001-decisions.md` 5.2 ("Does OMEN itself start a graph? No."). The code follows D9 for
   OM-01. (The settlement comment at `tests/developments.rs` that said the same was corrected in settlement
   `d5aed4d` and now agrees with section 1.)
2. Section 6: spec 19.1 says a later call "shall resume the unfinished epoch before processing a newer frontier"; this
   addendum restarts it at the newer frontier under spec 20, because resuming would evaluate the old frontier's
   narrative state against the new world (spec 20: "The CNG shall not combine data from different revisions in one
   evaluation").
3. Section 10 leaves the events a consuming condition has still to take in the world's journal, so a world must keep
   them until they are taken; one that does not stops the narrative's selections with `HISTORY_GAP` until it has them
   again. The specification asks the provider's checkpoint to include "all committed world events consumed by the
   CNG", and a world that trims its journal sooner (a host's own world may) is the owner's to allow or not.

## 13. Pending request records (6, 16; NEXUS 12.3, 14)

`ExternalRequest` (returned by `OmenDomain::read_pending_requests`) and each entry of
`NarrativeRunner::pending_requests` carry all fields required by spec 16 and spec 6, beside NEXUS 14's top-level
`graph_id` and `actor_id`:

- `binding_references`: ordered list of `{role_id, provider_id, world_id, entity_type, entity_id}` (`BindingReference`),
  one per entity bound to the occurrence's roles (sorted by `role_id`, preserving collective order), or the held role
  and entity on `core:place_hold` / `core:release_hold`; empty list `[]` when no roles are bound.
- `schema_version`: integer (`REQUEST_SCHEMA_VERSION` = `1`).
- `expected_provider_revision`: the world provider's opaque committed frontier revision (`Frontier.revision` through
  `ProviderView`, `r<revision>` by default on `WorldView::provider_revision`) for `"world"` requests after an epoch has
  read a frontier; `Null` (`None`) for `"host"` and `"disclosure"` requests, where a world provider revision does not
  apply. Updated on retry (`FailurePolicy::Retry`) to the latest world provider revision observed by the domain.

In the checkpoint (`ExternalRequest::to_value`), `binding_references` (when empty), `schema_version` (when `1`),
`expected_provider_revision` (when `None`), and the domain's `world_revision` / `world_provider_id` (when `None`) are
omitted so checkpoints written before these fields were added restore and hash cleanly with defaults (`[]`, `1`,
`None`). `NarrativeRunner::pending_requests` always includes all three keys.

**Migration for hosts reading `NarrativeRunner::pending_requests`:** additive only. Existing keys (`request_id`,
`instance_id`, `graph_id`, `occurrence_id`, `actor_id`, `target_adapter`, `action_type`, `parameters`, `created_tick`,
`deadline_tick`, `correlation_id`, `attempt`, `status`) are unchanged, and NEXUS's `PendingRequest::from_value` and
`conformance::check_pending_requests` ignore narrative-specific keys beyond the pinned contract fields. A host that
inspects request bindings, schema version, or expected world revision may read `binding_references`, `schema_version`,
and `expected_provider_revision` directly from each entry (`tests/contract.rs ::
pending_requests_carry_spec_16_binding_references_schema_version_and_expected_provider_revision`).

## 14. Concrete JSON encodings of SPECIFICATION.md 1.0 requirements (OM-R04.T1)

The following concrete JSON shapes implement requirements already present in `SPECIFICATION.md` 1.0 and are accepted in
schema version 1 packs (including existing content packs that omit `schema_version`), documented here for clarity and
owner ratification (`OWNER OM-R04.T1`):

1. **Condition operators (`src/logic.rs`, `src/load.rs`):**
   - `event_within { event_type, ticks }`: tests whether a committed event of `event_type` occurred within the last
     `ticks` logical ticks (spec §9.2 event occurrence and logical deadline predicate families; spec §10 recurrence).
   - `latest_obligation_is { obligation, status }`: tests the status of the most recently opened obligation of
     definition `obligation` (spec §10 "latest matching occurrence" correlation; spec §9.2 obligation status family).
   - `gate_active { gate_id }`: tests whether activation gate `gate_id` is currently active in the graph instance
     (spec §10 activation gates; spec §17 `activate_gate`).
   - `has_assertion { proposition }`: tests whether an active narrative assertion with `proposition` holds in the
     instance (spec §18 narrative assertion layer).
   The §9.1 general expression operators (`ordered comparison`, `set membership`, `existence`, `bounded count`) are
   specified and not built. They were held back under the old rule 3 and owner ruling D4 (a) until 2026-12-17, when
   decision D11 (`blackaxiom-nexus/ARCHITECTURE.md`) withdrew both.
2. **Gate effects (`src/schema.rs`, `src/load.rs`):**
   - `set_gate { gate }` and `clear_gate { gate }`: activate or deactivate a named instance gate (spec §10, §16, §17).
3. **Role world holds (`RoleHold`, `role.hold` in `src/schema.rs`, `src/load.rs`):**
   - `hold: { refuses: [action_id, ..], reason }` on a role definition: requests `core:place_hold` / `core:release_hold`
     on the world provider when the role is bound, rebound, or ended (spec §11.2: "Use the provider's authorized
     reservation operation when a world resource must remain available").
4. **Binding-scoped repeat limits (`RepeatScope::Binding`, `repeat.key_roles` in `src/schema.rs`, `src/load.rs`):**
   - `repeat: { scope: "binding", key_roles: [role_id, ..], max_count, cooldown_ticks, count_on_select }`: keys repeat
     counts and cooldowns by node ID and the bound entities of `key_roles` (spec §12.1: "Define a repeat key from the
     node ID, repeat scope, and configured binding key").
5. **Additional SPECIFICATION.md 1.0 JSON fields:**
   - `graph.default_policy` (spec §7.1, §13), `graph.allow_partial_binding_search` (spec §11.1),
     `graph.late_result_policy` / `node.late_result_policy` (spec §16.2), `role.binding_scope` (spec §11),
     `node.failure_policy: "substitute" | { kind: "substitute", role, max_substitutions }` (spec §8, §11),
     `edge.instance_scope` / `edge.binding_correlation` (spec §10), `outcome_group.resolution_scope` (spec §7.1) and
     `outcome_group.fallback` (spec §13: "A required milestone shall define ... a fallback policy").

## 15. Checkpoint format 2 and its declared migration (27.1, 27.3, 27.4; OM-R04.T5)

**Format 2** (`omen::CHECKPOINT_FORMAT_VERSION`) is what this release writes: `{ body: { format_version, engine_version,
domain_id, world_id, content_hash, state, state_hash, journal, traces, migrations: [id], request_schema_version },
checksum }` (specification 27.1: "Store format and engine versions"; the `traces` of section 9 are optional on reading).
**Format 1** is what the engine wrote before (BA-CAR-001 and BA-CAR-002 fix round 2's first commits): the same records
with the fields they did not carry yet left unsaid.

The migration is declared (`omen::CheckpointMigration`, `omen::registered_checkpoint_migrations()`): source format 1,
target format 2, id `omen:checkpoint:1>2`, a pure transformation of the serialized envelope (specification 28: "A
migration extension shall implement a pure transformation of serialized records"). It reads the format-1 records with
the meaning each unsaid field has (no attempt number is attempt 1; no matched-event sequence is "first in the order
recorded" (section 10); no request binding references, expected provider revision or record schema is `[]`, none and 1
(section 13); no obligation priority is zero (section 3); no traces are none (section 9)), verifies the state against
the hash its writer recorded, and writes the state again in the canonical form of format 2 with the migration in the
body's ledger. Stable ids, terminal outcomes and the journal's events are carried as they are; the content hash, the
domain and the world are the checkpoint's own. `omen::OmenDomain::migrate_checkpoint(&cp)` returns the checkpoint in
the current format on a copy; `restore_checkpoint` and `validate_checkpoint_compatibility` apply it themselves
(specification 27.3 step 2: "Apply registered migrations to copies of the records").

Refused, with the source and the receiving domain untouched:

- `INCOMPATIBLE_VERSION`: a checkpoint of a format no declared migration starts from ("unsupported omen checkpoint
  format N"), and a pending request at a record schema this engine does not read (specification 27.4: "Migrate pending
  request schemas only when the receiving adapter supports the migration": `REQUEST_SCHEMA_VERSION` is 1 and no request
  migration is declared). A finished request's record is history and is kept as it is.
- `INVALID_SCHEMA`: a body that does not match its checksum, a state that does not match its hash, and a record whose
  attempt number or record schema is not one (never coerced to 1).

A definition's content hash is over its derived form, so an engine release can change the hash of unchanged content.
A host that upgrades accepts the earlier hash of the same definitions in
`DomainConfig::archived_references.accepted_content_hashes` (as for specification 27.4's replacement rules); the
restored state is then verified under the hash the checkpoint was made with, and recorded afterwards under the
engine's own.

Content schema version 1 and version 2 run the same version-1 content to the same state hashes, step for step
(`tests/checkpoint_migration.rs`). Two of its checkpoints are files the format-1 engine wrote
(`tests/fixtures/checkpoint_format1_inquiry_*.json`); they restore with the state hash that engine recorded, and a run
resumed from one ends in the state the run that never stopped ends in.
