# Conditional Narrative Graph Engine (CNG)

**Document type:** Engineering specification  
**Version:** 1.0  
**Status:** Implementation baseline  
**Companion specification:** Persistent World Simulation Engine (PWSE), version 1.0

## 1. Purpose

Build a reusable engine that controls, records, and analyzes narrative developments in an interactive application. Define narrative possibilities as a graph of conditions, developments, dependencies, constraints, and outcomes. Evaluate the graph against committed world state, narrative state, and presentation state. Select eligible developments. Request their execution. Record their results.

The engine shall permit an author to specify required developments, optional developments, prohibited developments, and acceptable resolutions. The engine shall support autonomous simulation and authored narrative in the same application. It shall make the causes of narrative decisions available to authorized observers.

Use the engine in interactive fiction, games, simulations, training applications, and other applications that require conditional narrative control.

### 1.1 Writing conventions

- SHALL identifies a mandatory requirement. SHOULD identifies a preferred implementation. MAY identifies an optional capability.
- Use the same term for the same concept. Use qualified identifiers for definitions and stable identifiers for runtime records.
- Use logical time units. The host determines the meaning of a logical time unit.
- Examples define a neutral reference scenario. They do not limit content packs to that scenario.

## 2. Design objectives

| ID | Requirement |
|---|---|
| OBJ-01 | Execute graph definitions independently of a graphical interface. |
| OBJ-02 | Support multiple concurrent graph instances and narrative arcs. |
| OBJ-03 | Separate eligibility, selection, execution, and resolution. |
| OBJ-04 | Permit fixed and dynamic participant assignments. |
| OBJ-05 | Maintain authored constraints and unresolved narrative obligations. |
| OBJ-06 | Preserve world history, narrative history, and presentation history separately. |
| OBJ-07 | Explain eligibility, selection, exclusion, and resolution from recorded evidence. |
| OBJ-08 | Produce identical results from identical committed inputs, content, seed, and configuration. |
| OBJ-09 | Support checkpoint, restore, replay, and isolated counterfactual execution. |
| OBJ-10 | Support independent deployment and integration with PWSE through an adapter. |
| OBJ-11 | Support static validation and bounded runtime reachability analysis. |
| OBJ-12 | Permit replacement of predicates, selection policies, and presentation adapters through defined interfaces. |

## 3. Scope and ownership

The CNG owns narrative state. A world provider owns world state. The host owns application execution and presentation. The CNG shall request changes through the authorized interfaces of these components.

| CNG owns | World provider owns | Host owns |
|---|---|---|
| Graph definitions and instances | Entities and their lifecycle | Rendering and input |
| Narrative role bindings | Relationships and resources | External interaction execution |
| Node lifecycle and outcomes | Actions and world consequences | Presentation delivery |
| Narrative obligations | World facts and observer beliefs | Logical time advancement |
| Narrative constraints | Committed world event journal | Storage location and lifecycle |
| Selection and execution requests | World revisions and checkpoints | Audience identity and access policy |
| Narrative and disclosure records | World command validation | Mapping content to application assets |

A CNG constraint shall control CNG selection and execution requests. A constraint shall control an autonomous world action only when the world provider exposes an authorized policy interface for that action. Do not silently change world state to satisfy a narrative condition.

The CNG shall operate in standalone mode with a deterministic reference world provider. It shall not require PWSE, a specific genre, a language model, a rendering framework, or a particular form of interaction.

## 4. Terms

| Term | Definition |
|---|---|
| Graph definition | An immutable, versioned collection of narrative definitions. |
| Graph instance | Runtime state created from one graph definition and context. |
| Arc | A named group of related nodes and obligations. |
| Node | A definition of a possible narrative development. |
| Occurrence | One runtime execution of a node for a specified graph instance and binding set. |
| Edge | A typed dependency between node definitions. |
| Condition | A pure expression that returns true, false, or unknown. |
| Trigger | A reason to evaluate a condition or a completion rule. |
| Role | A named requirement for an entity or collection of entities. |
| Binding | An assignment of an entity to a role. |
| Candidate | An eligible node with a valid provisional binding set. |
| Selection | An arbitration decision that reserves a candidate for execution. |
| Request | A durable instruction to a world provider or host. |
| Outcome | A named result of an occurrence. |
| Effect | A proposed narrative state change or external request. |
| Obligation | A record of a narrative matter that requires an authorized disposition. |
| Constraint | A rule that limits permitted selections or requests. |
| Projection | A read-only representation of committed state for an observer. |
| Disclosure | An acknowledged presentation of information to an audience. |
| Trace | A record of evaluation, selection, execution, and causal references. |
| Epoch | One bounded CNG processing cycle against a specified input frontier. |
| Frontier | The world revision, event cursor, and logical tick used for evaluation. |

## 5. Architecture

```text
Authoring tools / Host application
             |
      CNG public API
             |
      Runtime coordinator ---- Query and explanation service
             |
  +----------+----------+----------+----------+
  |          |          |          |          |
 Registry  Conditions  Bindings  Scheduler  Execution
  |          |          |          |          |
  +----------+----------+----------+----------+
             |
   Narrative transaction store
      |        |         |
   Journal   Outbox   Checkpoints
             |
       Provider adapters
      /                 \\
 World provider      Presentation host
```

### 5.1 Dependency rules

1. The coordinator shall own the order of runtime phases.
2. The registry shall load and validate immutable definitions.
3. The condition evaluator shall read snapshots. It shall not write state or consume random values.
4. The binding resolver shall enumerate and rank assignments. It shall not create world entities.
5. The scheduler shall select candidates and reserve narrative capacity.
6. The execution service shall create requests and process outcomes.
7. The transaction store shall commit narrative state, journal events, and outbox records atomically.
8. Adapters shall translate requests and committed events. They shall not write directly to narrative state.
9. Query and analysis services shall not change a live instance.

### 5.2 Reference repository structure

```text
cng/
  core/             # coordinator, transactions, logical time
  definitions/      # graph registry, schema validation, compiler
  conditions/       # evaluator, predicate registry, dependency index
  bindings/         # role resolution, reservations
  scheduling/       # eligibility, arbitration, constraints
  execution/        # occurrences, outcomes, durable outbox
  obligations/      # creation, disposition, escalation
  knowledge/        # narrative assertions, disclosure history
  history/          # journal and causal references
  introspection/    # inspector, explanation, reachability
  persistence/      # checkpoint, migration, replay
  adapters/         # reference world, PWSE, host interfaces
  schemas/          # versioned data contracts
  tools/            # validator, inspector, batch runner
  examples/         # neutral reference content pack
  tests/            # unit, integration, replay, fault tests
```

## 6. Common data conventions

Use UTF-8 text and serializable records. Use qualified definition IDs such as `example:reveal_report`. Use stable opaque IDs for graph instances, occurrences, requests, obligations, and events. Do not reuse an ID after a record becomes terminal.

Use integers for logical ticks, priorities, weights, and fixed-point scores. Use a configured fixed-point scale for fractions. Reject numeric overflow. Sort unordered sets by stable ID before canonical serialization. Preserve explicitly ordered lists. Distinguish a missing field, a null value, and an unknown query result.

Every mutable record shall contain its ID, schema version, creation tick, last revision, and status. Every external reference shall include provider ID, world ID, entity type, and entity ID. A reference shall not imply that the entity remains available.

Use a canonical encoding and a documented hash algorithm for content and state hashes. Exclude caches, physical timestamps, and diagnostic display formatting from semantic state hashes.

## 7. Content packs and graph definitions

A content manifest shall declare pack ID, version, schema version, dependencies, required provider capabilities, predicate extensions, action schemas, and definition files. Reject duplicate IDs unless an explicit override contract permits the replacement. Resolve dependencies before validation. Pin the content hash for each running instance.

### 7.1 Graph definition schema

```json
{
  "id": "example:inquiry",
  "version": 1,
  "arcs": ["example:investigation"],
  "roles": ["example:reviewer", "example:witness"],
  "nodes": ["example:open_inquiry", "example:reveal_report", "example:close_inquiry"],
  "edges": ["example:open_before_reveal"],
  "constraints": ["example:one_hearing"],
  "outcome_groups": ["example:inquiry_resolution"],
  "default_policy": "hybrid",
  "completion_condition": {"op":"all_obligations_disposed"}
}
```

A graph may define required terminal outcome groups. Each group shall specify its minimum and maximum accepted outcome count, eligible member outcomes, and resolution scope. A graph shall reach `resolved` only when its completion condition is true and required groups and obligations satisfy their declared terminal policies.

### 7.2 Graph instance

Store instance ID, definition ID and version, content hash, context parameters, bound provider world, current frontier, arc states, node counters, occurrences, persistent bindings, obligations, constraints, and random stream state.

Instance states: `created`, `running`, `suspended`, `resolved`, `failed`, `cancelled`.

A suspended instance shall consume committed inputs and update its cursor. It shall not select new occurrences. Active requests shall follow their configured suspension policy. Resume shall evaluate current state. Terminal instances shall retain history and reject new selection.

## 8. Node definitions

Each node shall define the following fields. Supply defaults only where the schema specifies them.

| Field | Type and function |
|---|---|
| `id`, `version`, `arc_id` | Definition identity and arc membership |
| `kind` | `observe`, `world_action`, `host_task`, `disclose`, `narrative` |
| `roles` | Role references and binding rules |
| `triggers` | Event, time, dependency, or explicit evaluation triggers |
| `eligibility` | Condition expression |
| `invalidation` | Condition expression and applicable lifecycle states |
| `policy` | Narrative control policy |
| `priority`, `cost` | Integer scheduler inputs |
| `exclusion_keys` | Shared capacity and incompatibility keys |
| `repeat` | Occurrence count, scope, cooldown, and reset policy |
| `timeout` | Logical deadline and permitted disposition |
| `start_effects` | Narrative transaction and request definitions |
| `outcomes` | Named result conditions and effect definitions |
| `failure_policy` | Retry, suspend, substitute, fail, or invalidate |
| `obligation_rules` | Creation and disposition rules |
| `visibility_policy` | Observer and audience access controls |

### 8.1 Node kinds

An observe node recognizes an existing committed occurrence in the world. It shall not request that the occurrence happen again. A world-action node requests an authorized provider action. A host-task node requests an interaction with a defined result schema. A disclose node requests delivery of specified information to an audience. A narrative node changes only narrative state.

### 8.2 Example node

```yaml
id: example:reveal_report
version: 1
arc_id: example:investigation
kind: world_action
roles: [example:witness, example:reviewer]
triggers:
  - event: example:report_found
  - event: relationship.changed
  - dependency: example:open_inquiry
eligibility:
  op: all
  args:
    - {op: available, role: witness}
    - {op: knows, observer: witness, fact: example:report}
    - {op: relationship_at_least, source: witness, target: reviewer,
       dimension: example:trust, value: 60}
policy: hybrid
priority: 40
cost: 1
repeat: {scope: instance, max_count: 1, cooldown_ticks: 0}
start_effects:
  - {type: request_world_action, action: example:share_report,
     actor: witness, recipient: reviewer}
outcomes:
  - id: shared
    when: {op: request_result_is, value: completed}
    effects:
      - {type: establish_assertion, assertion: example:report_shared}
  - id: refused
    when: {op: request_result_is, value: failed}
    effects: []
```

Validate every node reference, predicate signature, action parameter, outcome reference, and visibility policy before instantiation.

## 9. Conditions and triggers

### 9.1 Expression model

Use a typed expression tree. Support `all`, `any`, `not`, equality, ordered comparison, set membership, existence, bounded count, and registered predicates. Do not execute arbitrary text as code.

Use three-valued logic.

| Operation | Result rule |
|---|---|
| `all` | False if any operand is false; true if all are true; unknown otherwise. |
| `any` | True if any operand is true; false if all are false; unknown otherwise. |
| `not` | Invert true and false; preserve unknown. |

An empty `all` returns true. An empty `any` returns false. A missing or inaccessible required world value returns unknown. An unknown value shall not authorize a selection, effect, disclosure, or prohibited-action exception. Evaluation errors shall produce a structured diagnostic and shall not authorize execution.

### 9.2 Predicate contract

```text
signature() -> PredicateSignature
dependencies(arguments, context) -> DependencySet
evaluate(snapshot, arguments, bindings, observer) -> EvaluationResult
```

The evaluation result shall include truth value, predicate ID, relevant input values or redacted references, source revision, reason code, and causal event IDs where available. The predicate shall be deterministic and side-effect free. A predicate shall declare its maximum query cost or consume a configured work budget.

Required predicate families: entity availability, entity attribute, role assignment, resource quantity, relationship dimension, location access, institutional membership, world fact, observer belief, event occurrence, narrative outcome, obligation status, audience disclosure, logical deadline, and aggregate count.

### 9.3 Trigger handling

Triggers request evaluation; they do not establish truth. Index predicates by dependencies. On a committed event, mark affected expressions dirty. Re-evaluate time-dependent predicates when their deadline becomes due. Evaluate a new instance against its initial frontier. Perform a full invalidation when a provider cannot supply reliable dependency information.

For a historical event trigger, store the event ID and consumption scope. A node may evaluate the current state or the matched historical event. Declare which source each predicate uses. Do not infer past state from the current snapshot.

## 10. Semantic edges

Edges shall identify source node, target node, source outcome filter, instance scope, binding correlation, and operation.

| Type | Semantics |
|---|---|
| `requires` | Target eligibility requires a matching source terminal outcome. |
| `enables` | A matching source outcome satisfies a named activation gate. |
| `excludes` | Source and target cannot both achieve specified outcomes within the same scope. Reserve the exclusion key before execution. |
| `invalidates` | A matching source outcome creates an invalidation signal for the target. |
| `suspends` | Add a named suspension token to the target. |
| `resumes` | Remove the specified suspension token. |
| `escalates` | Add a configured urgency adjustment to the target. |
| `resolves` | Request disposition of a specified obligation. |
| `recontextualizes` | Create a new interpretation linked to a previous assertion or event. |

Evaluate dependency edges as conditions. Process effect edges once for each matching committed source occurrence and edge ID. Record their idempotency keys. Multiple suspension tokens shall remain independent. A resume shall not remove an unrelated token.

Use an explicit correlation rule for repeated nodes: same binding key, latest matching occurrence, any matching occurrence, or a specified occurrence. Reject ambiguous references. Preserve source events when an interpretation changes.

## 11. Role resolution

A role definition shall specify entity type, minimum and maximum cardinality, selection predicate, ranking expression, binding scope, distinctness constraints, availability requirements, and replacement policy.

Binding modes:

| Mode | Operation |
|---|---|
| Fixed | Resolve a specified entity reference. |
| Context | Resolve a value supplied at instance creation. |
| Dynamic | Select from the provider's eligible entities. |
| Inherited | Use a binding from a specified prior occurrence. |
| Collective | Select a bounded ordered set of entities. |

Binding scopes are occurrence, arc, and instance. A binding shall remain stable within its scope unless the replacement policy authorizes a change. Record the old and new references and the cause of each replacement. Do not substitute an entity after an irreversible request has been dispatched. Resolve or cancel that request first.

### 11.1 Assignment procedure

1. Read the current frontier and immutable context.
2. Resolve fixed, context, and inherited roles.
3. Enumerate candidates for dynamic and collective roles in stable ID order.
4. Apply type, availability, and eligibility predicates.
5. Construct assignment sets that satisfy cardinality, distinctness, and cross-role constraints.
6. Rank assignments with the configured integer score. Use stable ID order for ties.
7. Return the highest-ranked assignment or the configured number of alternatives.
8. Record rejected candidates and reason codes within the trace budget.

Apply a deterministic search limit. If the limit prevents a complete search, return `BINDING_SEARCH_LIMIT` and report whether the result is complete. A partial search shall not establish impossibility. The scheduler may use a valid assignment from a partial search only when the graph explicitly permits it.

### 11.2 Reservations

A reservation protects a narrative role, exclusion key, or scheduler capacity. It does not prevent autonomous changes to a world entity. Use the provider's authorized reservation operation when a world resource must remain available.

Acquire CNG reservations in canonical key order in the selection transaction. Release them at terminal disposition or at an explicitly defined suspension boundary. Revalidate bindings immediately before each external request. A provider shall validate its own preconditions at execution time.

## 12. Node lifecycle and occurrence identity

Distinguish candidate eligibility from occurrence state. Eligibility is a derived property of a node and provisional binding set at a frontier. Create a durable occurrence only when the scheduler selects the candidate. Use one unique occurrence ID for each selection.

```text
Candidate: dormant <-> eligible
                         |
                         v
Occurrence:           selected -> active -> resolved
                         |          |  |  |-> failed
                         |          |  |----> invalidated
                         |          |-------> suspended
                         |                      |
                         |                      +-> active
                         +-> invalidated
Active / suspended -> expired or cancelled
```

| State | Entry condition | Permitted exit |
|---|---|---|
| Selected | Reservations and selection record committed | Active, invalidated, cancelled, expired |
| Active | Start effects committed | Resolved, failed, suspended, invalidated, expired, cancelled |
| Suspended | Suspension rule committed | Active, invalidated, expired, cancelled, failed |
| Resolved | Named success outcome committed | None |
| Failed | Named failure outcome committed | None |
| Invalidated | Required condition becomes impossible or invalidation rule succeeds | None |
| Expired | Logical deadline and expiry rule succeed | None |
| Cancelled | Authorized cancellation completes | None |

An eligible candidate shall become dormant when eligibility becomes false or unknown. An active occurrence shall not become dormant. Apply its active-state invalidation and suspension rules instead. Terminal occurrences shall not reopen. A retry shall create a new occurrence or a new request attempt according to the retry policy. Preserve all prior attempts.

### 12.1 Repeat policy

Define a repeat key from the node ID, repeat scope, and configured binding key. Count selected attempts and terminal outcomes separately. Specify which count enforces `max_count`. Define cooldown start as selection or terminal tick. Define whether a failed or cancelled attempt consumes capacity. A once-only node shall not produce multiple concurrent occurrences for the same repeat key.

### 12.2 Timeout and invalidation

Specify a deadline relative to selection, activation, or a named event. Evaluate deadlines on logical time. Define precedence when completion and expiry occur at the same tick. The default precedence is committed input sequence before deadline processing at that frontier. A terminal occurrence with pending external work shall retain reconciliation records. Do not assume cancellation reverses a completed world action.

## 13. Narrative control policies

Apply policy at graph, arc, and node level. The most specific explicit policy applies. A parent hard constraint remains in force for all descendants. A node policy shall not grant a capability that the host or provider denies.

| Policy | Permitted behavior |
|---|---|
| Observational | Recognize and classify committed events. Do not issue world-changing requests. |
| Emergent | Select developments when existing conditions permit them. Do not request actions solely to satisfy an ineligible node. |
| Hybrid | Maintain required milestones and obligations. Select alternate participants and resolutions within declared constraints. |
| Directed | Request authorized preparatory actions that create opportunities for a milestone. |
| Scripted | Execute an explicitly authored order with configured gates and alternate outcomes. |

A directed policy shall use authored preparatory nodes or registered planners. A planner shall return a bounded list of proposed steps, prerequisites, expected effects, and cost. Validate each step as a normal action. Do not assert that predicted effects occurred. Replan from committed outcomes. Limit attempts and planning depth.

A required milestone shall define acceptable resolutions, a deadline or evaluation boundary, and a fallback policy. If no permitted resolution is available, record `MILESTONE_BLOCKED`. Do not manufacture a world event. A scripted policy shall define an alternate disposition when an external prerequisite cannot be satisfied.

## 14. Constraints and authorial control

A constraint shall contain ID, scope, evaluation phase, condition, severity, target, reason code, and optional expiry. Scope may be node, arc, instance, or shared narrative domain. Evaluation phases include candidate, selection, request, outcome, and completion.

Hard constraints prohibit the target operation when the condition does not permit it. Soft constraints adjust the candidate score. Informational constraints produce diagnostics only. Hard constraints shall not be overridden by scores or random selection.

Support the following control mechanisms:

| Mechanism | Requirement |
|---|---|
| Required milestone | Require one of a set of declared outcomes before graph completion. |
| Prohibited development | Reject a candidate or request when a prohibition applies. |
| Exclusion | Reserve a key so that incompatible occurrences cannot execute together. |
| Sequence | Require a prior outcome or minimum logical interval. |
| Participant continuity | Maintain a binding across specified occurrences. |
| Disclosure order | Require prior acknowledged disclosures. |
| Capacity | Limit active occurrences in a scope. |
| Deadline | Require disposition by a declared logical tick. |
| Intervention limit | Limit preparatory actions, retries, and directed requests. |

When constraints conflict, reject the affected operation and emit a trace that identifies the conflicting constraints. Apply a configured graph fallback. The authoring validator shall detect contradictions that can be proved from static definitions.

## 15. Scheduling and arbitration

The scheduler shall separate a possible development from an authorized selection. It shall operate against a fixed frontier and an ordered candidate set.

### 15.1 Score

Use the following reference score with integer terms and configured weights:

```text
score = base_priority
      + urgency_adjustment
      + obligation_adjustment
      + context_adjustment
      + age_adjustment
      - recurrence_penalty
      - cost_penalty
```

Define the range and maximum value of every term. Clamp or reject overflow according to the numeric configuration. Score terms shall use only committed data and candidate bindings. Record the term values for each ranked candidate. Do not consume random values during query or inspection.

### 15.2 Selection procedure

1. Enumerate dirty candidates and retain still-valid candidates from the current frontier.
2. Resolve provisional bindings.
3. Evaluate eligibility, dependency gates, repetition rules, and hard constraints.
4. Calculate scores for candidates that pass.
5. Sort by descending score, then by graph instance ID, node ID, and binding key. An optional seeded lottery may replace the final tie rule when declared by content.
6. Examine each candidate in order. Check shared capacity, exclusion keys, narrative budgets, and reservations.
7. Select the candidate if all checks pass. Reserve capacity and commit the selection.
8. Record deferred candidates and the exact reason for deferral.
9. Stop when the epoch budget is exhausted or no permissible candidate remains.

A budget shall define its scope, replenishment tick, capacity, and cost units. Do not replenish a time-based budget on repeated evaluation at the same logical tick. Age adjustment shall be bounded. A candidate shall not gain priority solely because a host repeatedly calls a query.

### 15.3 Concurrency

Use one serialized commit sequence per narrative domain. Independent domains may evaluate concurrently. Recheck the expected narrative revision when committing a selection. If it changed, discard the stale selection and evaluate again. A shared exclusion key shall have one atomic reservation owner. Do not hold a database transaction while waiting for a provider or host result.

## 16. Effects, requests, and outcomes

Narrative effects shall use registered operations. Required operations include setting an assertion, establishing a binding, opening an obligation, disposing an obligation, adding or removing a suspension, adjusting urgency, recording a named outcome, and creating an external request.

An external request shall contain request ID, occurrence ID, attempt number, target adapter, action type, parameters, binding references, schema version, expected provider revision where applicable, creation tick, deadline, correlation ID, and status.

### 16.1 Execution procedure

1. Load a selected occurrence and verify its reservations.
2. Revalidate applicable hard constraints and binding availability at the current frontier.
3. Construct start effects and request records. Validate all schemas.
4. Commit the narrative effects, active state, journal records, and outbox entries in one transaction.
5. Dispatch requests after commitment.
6. Receive a validated, correlated result or committed provider event.
7. Evaluate outcome conditions against the specified result and current frontier.
8. Commit one named terminal outcome, its effects, obligation dispositions, and reservation releases in one transaction.
9. Mark dependent expressions dirty.

Outcome definitions shall have an explicit order or be mutually exclusive. If several conditions match without a declared order, emit `AMBIGUOUS_OUTCOME` and suspend resolution. A result that matches no outcome shall use the configured default outcome or a defined failure policy. Do not report completion on a queued acknowledgment.

### 16.2 Durable request protocol

Request states: `pending`, `dispatched`, `acknowledged`, `completed`, `failed`, `cancel_requested`, `cancelled`, `expired`.

The sender shall persist the request before dispatch. The receiver shall use request ID as its idempotency key or implement a durable receipt mapping. Retry transport failures with the same request ID and payload. A new semantic attempt shall use a new request ID. Reject duplicate IDs with different payloads. Store result payload hashes and terminal receipts.

For receivers without idempotent execution, use an explicit reconciliation operation before retry. Do not perform an unverified duplicate external action. Late results shall remain in the causal journal. Apply the configured late-result disposition; do not overwrite a terminal occurrence. A compensation is a new authorized action, not deletion of the original event.

### 16.3 Transaction failure

If validation fails before commit, roll back all narrative changes. If a provider rejects a committed request, record the rejection and resolve or retry under the node policy. The CNG and provider do not require a distributed atomic transaction. Use durable requests, correlated receipts, and reconciliation at restore boundaries.

## 17. Narrative obligations

An obligation represents an established matter that requires a disposition. The engine shall not assume that completion means fulfillment. A broken promise, failed inquiry, or lost opportunity may be an authorized resolution.

Each obligation shall contain obligation ID, definition ID, instance ID, opening occurrence and event references, relevant bindings, status, priority, creation tick, deadline, permitted dispositions, resolution conditions, and escalation policy.

```yaml
id: example:account_for_missing_report
open_on: example:open_inquiry
permitted_dispositions: [explained, unresolved_by_agreement, impossible]
deadline_ticks: 20
escalation:
  - {after_ticks: 10, urgency_delta: 20}
  - {after_ticks: 20, activate_gate: example:review_deadline}
closure_required: true
```

Obligation states: `open`, `suspended`, `fulfilled`, `broken`, `waived`, `invalidated`. Map each authored disposition to a terminal state. Require a cause event and a condition or authorized command for each disposition. An expired deadline shall trigger escalation or a declared disposition; it shall not silently close an obligation.

A graph shall not complete while a required obligation remains open or suspended. Record blocked closure with the obligation IDs. An escalation shall apply once per configured threshold. Use the obligation ID and threshold ID as the idempotency key.

## 18. Knowledge, interpretation, and presentation

Keep four information layers separate.

| Layer | Owner and meaning |
|---|---|
| World record | Provider's committed events and facts. |
| Observer belief | Provider's representation of what an observer knows or believes. |
| Narrative assertion | CNG record of an established interpretation or narrative proposition. |
| Audience disclosure | CNG record of information acknowledged as presented to an audience. |

An assertion shall have an ID, proposition, perspective, supporting references, status, creation event, and optional superseded assertion ID. A new interpretation shall reference the previous assertion. Do not alter a provider event or erase an earlier interpretation. Distinguish an assertion of belief from an assertion of verified world fact.

A disclosure request shall specify audience ID, content reference, permitted facts, perspective, presentation parameters, and acknowledgment schema. Record disclosure only when the host confirms presentation. Do not disclose hidden information through an unauthorized projection, error message, trace, or candidate explanation. The host determines the rendered form.

Define whether a predicate uses world records, observer beliefs, narrative assertions, or disclosures. Reject implicit substitution between these layers. A disclosure may precede or follow a world event in presentation order. Preserve the original world tick and the disclosure sequence independently.

## 19. Runtime processing and logical time

The host controls time. The CNG shall read time from its configured clock. When integrated with a world provider, use the provider's committed tick. Do not advance that tick from a query or narrative selection. Standalone mode shall expose a host-controlled clock.

### 19.1 Epoch procedure

1. Obtain a consistent provider frontier: world ID, tick, revision, and journal cursor.
2. Read the ordered committed inputs up to that frontier. Validate continuity and identity.
3. Commit accepted input records and the updated cursor. Deduplicate by provider ID and event ID.
4. Apply matched request results, observation triggers, and dependency effects.
5. Process due deadlines, suspensions, and obligation escalations.
6. Evaluate dirty conditions and provisional bindings.
7. Select eligible candidates within the remaining budget.
8. Activate selected occurrences and commit durable outbox entries.
9. Evaluate graph completion conditions.
10. Return the new narrative revision, trace cursor, pending requests, and work status.

If work remains after a budget limit, preserve a deterministic continuation token. A later call shall resume the unfinished epoch before processing a newer frontier. Dispatch may occur after a committed phase. Results from that dispatch belong to a subsequent input epoch. Do not recursively call the provider from a predicate or provider event callback.

### 19.2 Input ordering and feedback

Use provider event sequence for committed world events. Use the CNG gateway's durable input sequence for independent host inputs. Define an explicit merge rule: at one frontier, apply world events in provider sequence, then host inputs in gateway sequence, then deadline evaluation. Record this order. Reject or reconcile events from an unknown world or incompatible history.

Limit causal chain depth, occurrences per epoch, predicate evaluations, binding combinations, and outbound requests. When a limit is reached, return `WORK_LIMIT_REACHED` and preserve pending work. Detect repeated equivalent semantic states in a zero-time reaction chain. Suspend the offending chain and record a cycle diagnostic. Intentional recurrence shall require a changed repeat key, a new trigger, or a later tick.

## 20. World provider and host adapter contracts

```text
capabilities() -> CapabilitySet
get_frontier(world_id) -> Frontier
query_at(frontier, query, observer) -> ProjectionPage
read_events(world_id, after_cursor, through_cursor, limit, observer) -> EventPage
submit_action(request) -> Receipt
get_request_status(request_id) -> Receipt
cancel_request(request_id) -> Receipt
```

The world provider shall expose a consistent snapshot for the duration of an epoch or provide an equivalent versioned read contract. The CNG shall not combine data from different revisions in one evaluation. If the snapshot expires, restart the uncommitted evaluation at a new frontier and record the restart. A gap in the event stream shall stop progression until the adapter restores the missing inputs or a compatible checkpoint.

```text
host.capabilities() -> CapabilitySet
host.submit_task(request) -> Receipt
host.submit_disclosure(request) -> Receipt
host.get_request_status(request_id) -> Receipt
host.cancel_request(request_id) -> Receipt
```

Use structured capability declarations for optional operations, such as reservation, snapshot export, cancellation, and isolated cloning. Reject content that requires an unavailable capability before graph activation. Supply a deterministic in-memory provider and a mock host for standalone tests.

## 21. PWSE integration profile

Use the existing PWSE public API as the provider boundary. Do not add direct access to PWSE mutable records. Map CNG provider operations as follows.

| CNG operation | PWSE operation |
|---|---|
| Read committed state | `query` with observer context and committed revision |
| Read history | `read_events` with sequence cursor and observer context |
| Request world action | `submit_command` with configured action command type |
| Check asynchronous execution | Final command receipt or correlated committed event |
| Read external interaction | `read_pending_tasks` |
| Complete external interaction | `submit_command` with `resolve_external_task` |
| Export world state | `export_checkpoint` |
| Restore independent world | `restore_world` |
| Verify state | `get_state_hash` |

The integration adapter shall map CNG request ID to PWSE command ID. Use the PWSE command envelope: `command_id`, `type`, `schema_version`, `issuer_id`, `effective_tick`, `expected_revision`, and `payload`. Configure the issuer authority. Use a registered PWSE command type for each requested action. Preserve correlation IDs in the adapter receipt mapping.

A queued PWSE receipt shall leave the CNG request nonterminal. A final PWSE receipt shall report the execution result. Match any resulting external task to the original action through stable IDs. Use the PWSE external task result protocol for world-owned interactions. Do not create a second independent host task for the same interaction.

### 21.1 Integration loop

```text
Host submits world input
  -> Host calls PWSE.step or PWSE.advance_to
  -> Adapter reads committed PWSE frontier and events
  -> Host calls CNG.process_epoch
  -> CNG commits narrative requests
  -> Adapter submits authorized PWSE commands or host tasks
  -> Host processes next permitted world boundary
  -> Adapter returns committed results to CNG
```

The host shall control whether another world step is permitted. A narrative request shall not advance PWSE time by itself. Use configured effective ticks and respect the PWSE command scheduling rules.

When a provider does not retain historical snapshots for `query`, the adapter shall establish a consistent frontier by coordinating a read boundary with the host. It shall not claim that the PWSE query interface supplies arbitrary historical snapshots. Use isolated restored checkpoints for counterfactual execution.

### 21.2 Deployment profiles

Standalone: use the reference provider and host. Observational: read world events and record narrative developments without world requests. Integrated: permit configured world actions and host tasks. Analysis: clone compatible world and narrative checkpoints and execute without live side effects. The same graph definitions shall work across profiles that supply their required capabilities.

## 22. Public API

Expose a native library interface. A process adapter may expose the same contracts over a transport. Return structured receipts. Keep transport details outside the engine core.

| Operation | Input | Output |
|---|---|---|
| `validate_content` | Manifest and definitions | Validation report |
| `create_domain` | Configuration, provider and seed | Domain handle |
| `instantiate_graph` | Domain, graph ID, context, command ID | Instance receipt |
| `submit_input` | Domain and command envelope | Input receipt |
| `process_epoch` | Domain, frontier, work budget | Epoch result |
| `read_pending_requests` | Domain, filters, cursor | Request page |
| `query` | Domain, query, observer context | Projection page |
| `read_history` | Domain, cursor, filters, observer context | Journal page |
| `explain_candidate` | Domain, node, binding, frontier, observer | Explanation |
| `explain_selection` | Domain, occurrence ID, observer | Decision trace |
| `analyze_graph` | Definition or instance, analysis configuration | Analysis report |
| `export_checkpoint` | Domain | Checkpoint envelope |
| `restore_domain` | Checkpoint and compatible content | Domain handle |
| `get_state_hash` | Domain | Canonical state hash |
| `close_domain` | Domain | Close result |

### 22.1 Input envelope

```json
{
  "command_id": "host:input:73",
  "type": "core:record_task_result",
  "schema_version": 1,
  "issuer_id": "host:controller",
  "expected_revision": 110,
  "payload": {
    "request_id": "request:19",
    "status": "completed",
    "result": {"choice_id":"accept"}
  }
}
```

Required input types include graph instantiation, suspension, resumption, cancellation, host task result, disclosure acknowledgment, administrative obligation disposition, and external event ingestion. Validate issuer authority, command schema, target identity, and expected revision. Record a canonical payload hash and receipt per command ID. Reject a duplicate ID with a different payload.

### 22.2 Results

Return `status`, `code`, `message`, `details`, relevant IDs, revision, and input or event cursor. Required error codes:

- `INVALID_SCHEMA`, `UNKNOWN_REFERENCE`, `NOT_AUTHORISED`, `INCOMPATIBLE_VERSION`.
- `REVISION_CONFLICT`, `DUPLICATE_CONFLICT`, `INVALID_TRANSITION`, `STALE_CURSOR`.
- `PRECONDITION_FAILED`, `CONSTRAINT_BLOCKED`, `MISSING_CAPABILITY`, `AMBIGUOUS_OUTCOME`.
- `BINDING_SEARCH_LIMIT`, `MILESTONE_BLOCKED`, `WORK_LIMIT_REACHED`, `HISTORY_GAP`, `PROVIDER_UNAVAILABLE`.

A rejected input shall not change narrative state. The gateway may retain a rejected-input audit receipt. A queued receipt shall not indicate a terminal execution result.

### 22.3 Queries

Queries shall return immutable values. Support filters, explicit sort order, limit, and cursor. Bind each cursor to a committed revision. An unavailable revision shall produce `STALE_CURSOR`. Queries shall not select nodes, advance time, dispatch requests, change budgets, or consume random values.

## 23. History and causal trace

Record narrative events only after commitment. Use monotonically increasing sequence numbers within a domain. Preserve event IDs and schema versions across migrations.

```json
{
  "event_id": "cng:event:55",
  "sequence": 55,
  "tick": 12,
  "type": "node.selected",
  "instance_id": "instance:4",
  "node_id": "example:reveal_report",
  "occurrence_id": "occurrence:17",
  "frontier": {"world_id":"world:1","revision":82,"event_cursor":145},
  "payload": {"score":65,"binding_key":"assignment:7"},
  "cause_event_refs": ["pwse:world:1:event:145","cng:event:52"],
  "correlation_id": "operation:9",
  "schema_version": 1
}
```

Use typed event references that identify the source journal. Reject forward references within the CNG journal. External references shall identify an accepted input or a verified provider event. Detect causal cycles. Use new events for corrections. Do not delete a prior decision because its consequences were unfavorable.

Maintain three ordered histories: provider world history, CNG narrative history, and audience presentation history. Link them by stable references. Do not assume that presentation order equals world order.

Record condition results, assignment alternatives, score components, hard constraint results, reservation outcomes, selected policy, outgoing request IDs, and named outcome IDs. Record truncation when a diagnostic budget limits alternatives. Keep sufficient committed inputs, configuration, and random state to reproduce decisions even when optional detailed traces are compacted.

## 24. Introspection and authoring tools

Provide structured explanations. Derive explanations from evaluator results and committed traces. Do not use generated prose as the source of an explanation. A display adapter may format the structured results.

### 24.1 Candidate explanation

Return node and instance IDs, frontier, eligibility status, candidate binding, predicate tree with truth values, dependency gates, repeat capacity, exclusion owners, required provider capabilities, and remaining constraints. For each false or unknown leaf, return the reason and source reference if access permits.

Distinguish these results:

| Status | Meaning |
|---|---|
| `eligible` | All eligibility checks passed. |
| `blocked` | One or more conditions failed. |
| `unknown` | The available data cannot establish eligibility. |
| `deferred` | Eligibility passed but scheduling did not select the candidate. |
| `exhausted` | Repeat policy or terminal scope prevents another occurrence. |
| `unavailable` | A required capability or binding cannot be supplied. |

An explanation shall distinguish the result at the historical decision frontier from a new evaluation against current state.

### 24.2 Selection explanation

Return the selected candidate, evaluated alternatives, score terms, ranking order, policy, tie result, budget use, reservation decisions, and reason codes for rejected or deferred alternatives. Report when an alternative was not evaluated because a search limit was reached.

### 24.3 Inspector views

Implement a machine-readable query for each view. A command-line tool or graphical editor may use these queries.

| View | Required data |
|---|---|
| Graph | Nodes, typed edges, arc membership, condition status, instance state |
| Conditions | Predicate tree, actual values, required values, data revision |
| Roles | Current bindings, eligible alternatives, replacement history |
| Timeline | World, narrative, and disclosure events with causal links |
| Scheduler | Eligible and deferred candidates, scores, budgets, reservations |
| Obligations | Open matters, deadline, escalation, authorized dispositions |
| Requests | Delivery state, receipts, deadlines, pending reconciliation |
| Outcomes | Required groups, terminal results, reachability classification |

The inspector shall support selection of a recorded frontier. It shall not change live state when the operator changes a display filter. Administrative controls shall use authorized commands and create audit records.

## 25. Static validation and analysis

### 25.1 Validation procedure

1. Validate document schemas and required fields.
2. Resolve all qualified references and dependency versions.
3. Validate predicate types, role cardinality, and request parameters.
4. Verify that required provider capabilities are declared.
5. Build the dependency graph. Identify strongly connected components.
6. Find required prerequisite cycles that have no possible initial source.
7. Find statically contradictory conditions and hard constraints.
8. Find disconnected nodes, undefined outcomes, and unreachable terminal groups.
9. Verify that each required obligation has at least one authorized disposition path.
10. Verify repeat limits, bounded reaction rules, and disclosure policies.
11. Return diagnostics with definition IDs, source paths, severity, and reason codes.

Treat cycles containing delayed or repeatable developments as valid when their rules bound execution. Do not reject all graph cycles. Reject a graph when validation identifies a fatal schema or dependency error. Classify other diagnostics as warnings or informational findings according to configured rules.

### 25.2 Reachability analysis

Distinguish structural reachability from feasibility under a world model. Use the following classifications:

- `structurally_unreachable`: a proof follows from graph dependencies alone.
- `proven_unreachable`: a proof follows from the declared bounded model and its assumptions.
- `witnessed_reachable`: a valid execution trace reaches the target.
- `not_observed`: no execution in the specified sample reaches the target.
- `unknown`: the available model or analysis budget cannot establish a result.

Include the initial state, model assumptions, search horizon, bounds, and witness or proof references in each report. A bounded search that exhausts its budget shall not report a proof of impossibility. Support path enumeration for small finite graphs and bounded state-space exploration for supported declarative predicates. Treat opaque extension predicates as unknown in static proofs unless they provide a verified analysis contract.

## 26. Replay and counterfactual execution

Support deterministic replay from a compatible checkpoint and ordered accepted inputs. Verify state hashes at configured checkpoints. Compare the first divergent event, input, state revision, and affected records when replay fails.

### 26.1 Counterfactual procedure

1. Select a compatible world and narrative checkpoint pair.
2. Restore both into an isolated analysis domain.
3. Apply the proposed change through an authorized analysis input or alternate content manifest.
4. Record the changed input, content hash, and analysis seed.
5. Execute the same ordered inputs or a declared alternate input policy.
6. Collect world outcomes, narrative outcomes, obligations, and causal traces.
7. Compare results against the baseline run.
8. Export the report. Do not dispatch live external requests.

Use an analysis host that supplies deterministic task results from a declared policy or recorded responses. When an alternate run requests a task for which no recorded response exists, use the analysis policy or mark the run incomplete. Do not silently reuse a response that belongs to a different task or binding.

### 26.2 Batch analysis

Accept a seed list, initial configurations, input policies, maximum ticks, and work limits. Report completed, failed, and incomplete runs separately. Measure outcome counts, time to milestone, unresolved obligation counts, blocked candidates, binding failures, intervention counts, and branch coverage. Report sample size and seed ranges. Use these results to identify narrative bottlenecks and overly dominant paths.

## 27. Determinism, persistence, and recovery

Use separate named random streams for each configured random selection policy. Derive stream seeds from the domain seed and stable stream ID. Persist stream state. Use canonical ordering for every iteration that can affect results. Use a single logical clock. Do not use physical time, thread completion order, or unspecified map order for decisions.

### 27.1 Checkpoint envelope

Store format and engine versions, domain ID, provider world ID, content manifest hashes, frontier, narrative revision, graph instances, obligations, bindings, reservations, scheduler budgets, random streams, pending work, input deduplication receipts, request outbox, journal cursors, and checksum.

Export only committed state. Include any continuation token and partial epoch progress. Do not save an uncommitted transaction. Use atomic replacement or transactional storage. Preserve the previous valid checkpoint until the replacement is verified.

### 27.2 Coordinated checkpoint

The host shall record a checkpoint manifest that identifies a compatible provider checkpoint, CNG checkpoint, provider event cursor, narrative input cursor, and adapter receipt state. Pause new dispatch at the save boundary or persist all in-flight requests for reconciliation. The provider checkpoint shall include all committed world events consumed by the CNG. It may contain later committed events when the CNG cursor identifies the unread suffix.

### 27.3 Restore procedure

1. Validate checksums, versions, world identity, content, and provider history compatibility.
2. Apply registered migrations to copies of the records.
3. Restore committed state and random streams.
4. Rebuild derived indexes and verify invariants.
5. Verify the state hash when the schema and content are unchanged.
6. Reconcile each pending external request against the receiver's receipt store.
7. Resume the unfinished epoch or read the next committed event suffix.
8. Enable dispatch after reconciliation completes.

Restore shall not activate nodes or consume random values before the host requests execution. Reject a checkpoint pair when the provider history cannot satisfy the saved CNG cursor. Do not duplicate irreversible actions after a crash.

### 27.4 Migration

A migration shall declare source and target versions. Preserve stable IDs, terminal outcomes, and historical event meanings. Map removed definitions to archived definitions or explicit replacement rules. Migrate pending request schemas only when the receiving adapter supports the migration. Validate graph references, reservations, and obligations after migration. Reject an incompatible checkpoint without modifying its source data.

## 28. Extension modules and operational limits

Each executable extension shall implement a versioned manifest and a declared interface. A predicate extension implements the contract in section 9. A ranking extension shall return a bounded score and its trace terms. An action adapter shall implement the receipt protocol in section 16. A migration extension shall implement a pure transformation of serialized records.

Declarative content shall not execute arbitrary code. Executable extensions shall run within the host's configured trust boundary. Validate permissions before granting a module access to provider projections or external request construction. Use the least privilege necessary for each observer and issuer.

Define configurable limits for nodes per graph, concurrent instances, active occurrences, predicate depth, binding combinations, requests per epoch, causal depth, retained trace size, event page size, and total work per epoch. Return a diagnostic and a continuation token when a runtime limit is reached. Reject definitions that exceed static limits. Bound memory use with paged journal storage and indexes.

Reference performance target: on a documented test machine, evaluate 1,000 simple nodes across 100 graph instances with 100 changed dependencies per tick. Run 1,000 ticks. Record median and 95th-percentile epoch latency, peak memory, evaluated predicate count, and journal size. Set release thresholds in the benchmark manifest. Verify that indexed evaluation reduces unnecessary evaluations relative to a full scan and produces identical semantic results.

## 29. Reference scenario

Build a neutral scenario named `example:inquiry`. A review institution investigates a missing report. Three individuals can act as witnesses. One individual holds the reviewer role. The world provider records report discovery, participant availability, relationship values, and information sharing.

The graph shall include these developments:

| Node | Trigger and result |
|---|---|
| `open_inquiry` | Observe a committed request for review. Open the required obligation. |
| `identify_witness` | Bind an available individual who knows the report's location. |
| `request_cooperation` | Request an authorized meeting when the selected witness is willing. |
| `reveal_report` | Request information sharing when knowledge and trust conditions pass. |
| `alternate_witness` | Bind another eligible participant when the original becomes unavailable. |
| `review_deadline` | Evaluate an outstanding obligation at its deadline. |
| `publish_findings` | Request disclosure of the permitted findings. Record acknowledgment. |
| `close_inquiry` | Resolve through a declared outcome and dispose of the obligation. |

The graph shall accept three terminal outcomes: explained, unresolved by agreement, and impossible. The graph shall maintain the same historical report-discovery event when a new interpretation changes its significance. Use two mutually exclusive closure outcomes to test shared reservation keys. Use one disclosure gate to test audience knowledge independently of world knowledge.

Run the scenario with at least three input sequences: cooperation succeeds; the original witness becomes unavailable and a substitute succeeds; no witness remains available and the deadline policy resolves the inquiry. Record all three as regression fixtures.

## 30. Acceptance tests

Run tests without a graphical interface. Use fixed content, seeds, inputs, and expected state hashes where appropriate. Assert the committed result and the applicable trace reason codes.

| ID | Test | Acceptance condition |
|---|---|---|
| AT-01 | Valid content | All references compile; manifest hash is stable. |
| AT-02 | Invalid reference | Validator identifies the source definition and rejects activation. |
| AT-03 | Three-valued logic | All truth-table combinations return the specified value. |
| AT-04 | Unknown prerequisite | Unknown does not authorize selection. |
| AT-05 | Reversible eligibility | Candidate becomes dormant when a prerequisite ceases to hold. |
| AT-06 | Dirty evaluation | Indexed and full evaluations give identical results. |
| AT-07 | Historical trigger | Matched event is processed once per consumption scope. |
| AT-08 | Dependency gate | Target remains blocked until the required source outcome commits. |
| AT-09 | Hard exclusion | Concurrent candidates cannot acquire the same exclusion key. |
| AT-10 | Role resolution | Correct assignment satisfies cardinality and distinctness. |
| AT-11 | Binding replacement | Replacement follows policy and records the previous binding. |
| AT-12 | Binding search limit | Partial search does not report impossibility. |
| AT-13 | Deterministic ranking | Identical candidates produce identical ranking and selection. |
| AT-14 | Hard versus soft constraints | A high score cannot override a hard prohibition. |
| AT-15 | Budget exhaustion | Deferred work resumes without duplicate selection. |
| AT-16 | Repeat limit | Selected or terminal count follows the configured repeat policy. |
| AT-17 | Cooldown | Repeated calls at the same tick do not replenish capacity. |
| AT-18 | Lifecycle | Illegal state transition is rejected. |
| AT-19 | Outcome collision | Ambiguous matching outcomes do not commit an arbitrary result. |
| AT-20 | Request acknowledgment | Queued receipt does not resolve an occurrence. |
| AT-21 | Duplicate request | Same request and payload produce one semantic execution. |
| AT-22 | Conflicting duplicate | Different payload with the same ID is rejected. |
| AT-23 | Crash after dispatch | Restore reconciles the original receipt without duplicate execution. |
| AT-24 | Provider rejection | Failure policy resolves or retries without unauthorized state changes. |
| AT-25 | Late result | Terminal occurrence remains unchanged; result is recorded. |
| AT-26 | Deadline tie | Input and deadline ordering follow the configured rule. |
| AT-27 | Obligation closure | Required open obligation prevents graph completion. |
| AT-28 | Escalation | Each threshold adjusts urgency once. |
| AT-29 | Alternate disposition | Authorized non-fulfillment permits graph completion. |
| AT-30 | Observer separation | World fact does not become audience knowledge without acknowledgment. |
| AT-31 | Confidentiality | Unauthorized queries and traces do not disclose restricted facts. |
| AT-32 | Reinterpretation | New assertion links to old assertion without changing history. |
| AT-33 | History gap | Processing stops until continuity is restored. |
| AT-34 | Reaction cycle | Equivalent zero-time state cycle is detected and suspended. |
| AT-35 | Static contradiction | Validator reports a provable impossible condition. |
| AT-36 | Bounded reachability | Exhausted search reports unknown, not proven unreachable. |
| AT-37 | Replay | All expected semantic hashes match. |
| AT-38 | Counterfactual isolation | Analysis changes do not modify live state or dispatch live work. |
| AT-39 | Checkpoint round trip | Restored state hash matches the original. |
| AT-40 | Incompatible checkpoint | Restore rejects the pair without modifying source checkpoints. |
| AT-41 | Query purity | Query and inspector calls do not change state, RNG, or budgets. |
| AT-42 | Independent instances | One instance does not alter another except through declared shared scope. |
| AT-43 | PWSE adapter | Queued command and correlated final result follow the specified loop. |
| AT-44 | Standalone execution | Reference scenario completes without PWSE or a graphical host. |
| AT-45 | Work-limit resume | Limited and unlimited execution produce equal semantic results for equal ordered inputs. |
| AT-46 | Missing capability | Required unsupported capability prevents graph activation. |
| AT-47 | Coordinated restore | Unread provider events are processed once after restore. |
| AT-48 | Policy isolation | Observational nodes issue no world-changing requests. |

### 30.1 Invariants

Check these invariants after every committed transaction in development and test builds:

1. Every runtime reference resolves or has an explicit archived reference policy.
2. Every terminal occurrence has exactly one terminal outcome or disposition.
3. Every active reservation has an authorized owner.
4. Every committed external request has one correlation record and one immutable payload hash.
5. No required obligation is unresolved in a resolved graph.
6. Event sequences increase and causal references do not form cycles.
7. Every saved binding satisfies its scope and replacement history contract.
8. Narrative state changes arise from authorized commands or committed effects.
9. A disclosure record has a matching acknowledgment.
10. No provider mutation occurs through a query or evaluator.

Use property-based tests for random valid graphs, input duplication, lifecycle transitions, and budget exhaustion. Use fault injection at every boundary between outbox commitment, dispatch, receipt, and outcome commitment. Run reference scenarios in continuous integration.

## 31. Implementation sequence

Deliver increments in dependency order. Each increment shall include schemas, source code, tests, and a runnable example. Do not introduce a host-specific dependency into the core.

| Increment | Deliverables | Exit condition |
|---|---|---|
| 1. Foundation | Data conventions, registry, transactions, event journal, reference provider | AT-01, 02, 41, 42 pass. |
| 2. Graph evaluation | Predicate evaluator, dependency compiler, triggers, edges, role resolution | AT-03–08, 10–12, 35 pass. |
| 3. Scheduling | Candidate lifecycle, arbitration, reservations, constraints, repeat and time rules | AT-09, 13–18, 26, 34, 45, 48 pass. |
| 4. Execution | Effects, outbox, adapters, results, cancellation, reconciliation | AT-19–25, 46 pass. |
| 5. Narrative state | Obligations, assertions, disclosures, terminal groups | AT-27–32 pass. |
| 6. Persistence and introspection | Checkpoints, migration, inspectors, trace queries, replay | AT-33, 37, 39–41, 47 pass. |
| 7. Analysis and integration | Bounded reachability, isolated batch runs, PWSE adapter, full reference scenario | AT-36, 38, 43, 44 pass; all regression tests pass. |

## 32. Definition of done

The engine is ready for integration when all of these conditions are true:

- All required public operations and schemas have versioned documentation.
- The reference provider and host execute the three reference scenario paths without graphical dependencies.
- All acceptance tests and transaction invariants pass.
- The same inputs and configuration reproduce semantic state hashes.
- A host can load a graph, process events, execute requests, save, restore, and inspect outcomes through the public interfaces.
- A content author can diagnose blocked developments, inspect alternative bindings, and identify unresolved obligations.
- An analysis domain can run alternate input sequences without affecting a live domain.
- The PWSE adapter conforms to the command, event, external task, and checkpoint contracts.
- Benchmark results satisfy the release thresholds in the benchmark manifest.
- The engine and each independently replaceable component have a documented integration example and a test suite.
