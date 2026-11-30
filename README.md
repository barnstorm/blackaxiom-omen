# BlackAxiom OMEN

**What it is for.** OMEN evaluates, coordinates and resolves conditional developments in a changing state: what may happen, when it becomes eligible, what it obliges, and how it ends. A quest or a story beat is one use. OMEN does not change world state itself (it asks through its outbox) and does not choose for actors. How the packages divide the work: [BlackAxiom architecture](https://github.com/barnstorm/blackaxiom-nexus/blob/main/ARCHITECTURE.md).

Conditional Narrative Graph Engine (CNG). Depends only on `blackaxiom-nexus` (`../blackaxiom-nexus`). Operates standalone with `ReferenceNarrativeWorld` or integrated with EDICT / any world provider through `WorldView`.

```
cargo test
cargo run --release --bin omen -- scenario
cargo run --release --bin omen -- analyze
```

## Implemented (full specification coverage)

- **Three-Valued Logic & Predicates (`omen::logic`)**: Kleene `TriBool` (`True`, `False`, `Unknown`), typed `CondExpr` evaluation with leaf traces, unknown never authorizing selection, and static contradiction detection (`AT-03`, `AT-04`, `AT-35`).
- **Graph Schema & Validation (`omen::schema`, `omen::domain`)**: `ContentPack` with stable manifest hashing, `GraphDef`, `NodeDef` (`observe`, `world_action`, `host_task`, `disclose`, `narrative`), `EdgeDef` (all 9 semantic edge types), `RoleDef` (fixed, context, dynamic, inherited, collective), `ConstraintDef` (hard vs soft), `ObligationDef` with once-per-threshold escalations, `OutcomeGroupDef`, and full §25.1 validation (`AT-01`, `AT-02`, `AT-46`, `AT-48`).
- **Runtime, Scheduling, Outbox & Obligations (`omen::domain`, `omen::state`)**: Bounded 10-step epochs, history-gap detection (`AT-33`), role resolution with `BINDING_SEARCH_LIMIT` (`AT-10`..`12`), deterministic 7-term scoring (`AT-13`), hard exclusion reservations (`AT-09`), repeat/cooldown limits (`AT-16`, `AT-17`), lifecycle validation (`AT-18`), `AMBIGUOUS_OUTCOME` detection (`AT-19`), durable idempotent outbox (`AT-20`..`25`), obligations & escalation (`AT-27`..`29`), audience disclosure gating (`AT-30`), confidentiality (`AT-31`), assertion reinterpretation (`AT-32`), zero-time cycle detection (`AT-34`), bounded reachability analysis (`AT-36`), counterfactual branching (`AT-38`), checkpoints & compatibility checks (`AT-39`, `AT-40`, `AT-47`), and all 10 §30.1 invariants (`check_invariants`).
- **Reference Scenario (`omen::scenario`)**: Complete `example:inquiry` graph with all three regression paths (`cooperation succeeds`, `substitute witness succeeds`, `deadline resolves impossible`) verified standalone (`AT-44`).
