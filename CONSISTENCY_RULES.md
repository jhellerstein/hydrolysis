# Consistency Label Rules

## Labels (strongest to weakest)

| Label | Meaning |
|-------|---------|
| SEQ_CONSISTENT | All replicas produce prefixes of the same deterministic sequence |
| PER_KEY_SEQ_CONSISTENT | Per key, all replicas produce prefixes of the same sequence |
| CONVERGENT_MULTISET | All replicas converge to the same multiset (requires ExactlyOnce) |
| CONVERGENT_SET | All replicas converge to the same set |
| CONVERGENT_LATTICE | All replicas converge under a custom lattice order (c+i fold) |
| LOCAL | Each replica is individually future-monotone, but replicas may diverge |
| INCONSISTENT | Proof failed — even a single replica may violate future-monotonicity |

## Two-phase analysis

### Phase 1: Monotonicity proof (pass/fail)

The type system handles ordering and retry nondeterminism:
- `NoOrder` stream → proof requires SetInclusion/MultisetInclusion goal
- `AtLeastOnce` stream → proof requires SetInclusion goal (not MultisetInclusion)
- `TotalOrder + ExactlyOnce` → proof can use Prefix goal

If the proof fails → INCONSISTENT.

### Phase 2: Consistency level

Two properties tracked through the proof:

**`max_level`** — caps the achievable consistency:
- c+i fold discharge → caps to CONVERGENT_LATTICE
- c-only fold on ExactlyOnce → caps to CONVERGENT_MULTISET
- ObserveNonDet converting KeyedStream→Stream → caps to PER_KEY_SEQ_CONSISTENT

**`batch_nondet`** — unresolved batch nondeterminism → LOCAL:
- Set by: `ObserveNonDet` (trusted=false) where inner is Unbounded and output is Bounded
  (this is the `batch(&tick, nondet!(...))` pattern)
- Cleared by: `scan` (associative by definition) — the only operator that clears
- NOT set by: ordering assertions (ObserveNonDet where both sides are streams)
- NOT set by: key interleaving (ObserveNonDet converting KeyedStream→Stream)

### Final label

```
if !proof_passed     → INCONSISTENT
if batch_nondet      → LOCAL
else                 → min(max_level, goal_level(goal))
```

Where goal_level maps:
- Prefix → SEQ_CONSISTENT
- MultisetInclusion → CONVERGENT_MULTISET
- SetInclusion → CONVERGENT_SET
- Lattice → CONVERGENT_LATTICE

## Goal compatibility

| Goal | Requires |
|------|----------|
| Prefix | TotalOrder input at batch/scan/network boundaries |
| MultisetInclusion | ExactlyOnce retry semantics |
| SetInclusion | (always compatible) |
| Lattice | Singleton or KeyedSingleton collection kind |

## Phase 1: Operator proof table

| Operator | Preserves goals | Discharges when |
|----------|----------------|-----------------|
| source, singleton_source, external_input, counter | — | always |
| cycle_source | inherits cycle proof | — |
| cast, begin_atomic, end_atomic, yield_concat | all | — |
| tee, partition | all (follows shared subtree) | — |
| map, flat_map, filter, filter_map, inspect | all | — |
| enumerate, unique, resolve_futures* | SetInclusion, MultisetInclusion | — |
| defer_tick | SetInclusion, MultisetInclusion, Lattice | — |
| sort | — | bounded input |
| scan | Prefix (TotalOrder input), SetInclusion, MultisetInclusion | — |
| fold/reduce (c+i) | SetInclusion, MultisetInclusion, Lattice | unbounded input |
| fold/reduce (c only, ExactlyOnce) | MultisetInclusion | unbounded input |
| fold/reduce (not c+i) | — | bounded input (Prefix needs associativity) |
| batch | Prefix (TotalOrder input), SetInclusion, MultisetInclusion | — |
| observe_nondet | all | — |
| chain (bounded first) | all | — |
| chain (unbounded first) | SetInclusion, MultisetInclusion | — |
| join, cross_product | SetInclusion, MultisetInclusion | — |
| join_half/join_bounded | all (right must be bounded) | — |
| cross_singleton | Prefix, SetInclusion, MultisetInclusion | — |
| difference, anti_join | SetInclusion, MultisetInclusion (neg must be bounded) | — |
| network | Prefix (TotalOrder output), SetInclusion, MultisetInclusion | cross-location to cluster (non-SetInclusion) |

## Phase 2: Operator effects on consistency level

| Operator | batch_nondet | max_level |
|----------|-------------|-----------|
| ObserveNonDet (trusted=false, Unbounded→Bounded) | SET | — |
| ObserveNonDet (trusted=false, KeyedStream→Stream) | — | cap PER_KEY_SEQ |
| ObserveNonDet (trusted=true) | — | — |
| ObserveNonDet (ordering assertion, Stream→Stream) | — | — |
| scan | CLEAR (only operator that clears) | — |
| fold/reduce (c+i, unbounded) | propagate from input | cap CONVERGENT_LATTICE |
| fold/reduce (c only, ExactlyOnce, unbounded) | propagate from input | cap CONVERGENT_MULTISET |
| fold/reduce (bounded, any) | — (discharges, no propagation) | — |
| all others | — | — |
