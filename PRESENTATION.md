# Automated Consistency Analysis for Hydro Programs

---

## Slide 1: The Problem

**Question:** Does my distributed program produce consistent results across replicas?

- Different replicas receive messages in different orders
- Network may duplicate messages
- Tick boundaries (batching) differ across replicas

**Without analysis:** Deploy, observe anomalies in production, debug.

**With analysis:** Get a consistency label at compile time.

---

## Slide 2: Consistency Labels (Hierarchy)

| Label | Guarantee |
|-------|-----------|
| **SEQ_CONSISTENT** | All replicas produce prefixes of the same deterministic sequence |
| **PER_KEY_SEQ** | Per key, all replicas produce the same sequence |
| **CONVERGENT_MULTISET** | All replicas converge to the same multiset |
| **CONVERGENT_SET** | All replicas converge to the same set |
| **CONVERGENT_LATTICE** | All replicas converge under a custom lattice order |
| **LOCAL** | Each replica is future-monotone, but replicas may diverge |
| **INCONSISTENT** | Not future-monotone — even a single replica may produce contradictory outputs |

---

## Slide 3: Three Sources of Nondeterminism

| Source | What differs across replicas | Example |
|--------|------------------------------|---------|
| **Ordering** | Message arrival order | Two clients write concurrently |
| **Multiplicity** | Which messages are duplicated | Network retry after partition |
| **Batching** | Which elements land in which tick | Async message arrival timing |

Each source can break consistency if not handled by the program.

---

## Slide 4: Hydro's Stream Type System

Every stream carries three type-level properties:

```
Stream<T, Location, Boundedness, Ordering, Retry>
```

| Property | Values | Meaning |
|----------|--------|---------|
| **Ordering** | `TotalOrder` / `NoOrder` | Are elements in a deterministic sequence? |
| **Retry** | `ExactlyOnce` / `AtLeastOnce` | Can elements be duplicated? |
| **Boundedness** | `Bounded` / `Unbounded` | Is the collection complete (tick-local)? |

These propagate through the dataflow and constrain what operators are allowed.

---

## Slide 5: What Hydro's Types Enforce (Compile-Time)

The type system **prevents** certain anomalies at compile time:

| Anomaly | Type system rule |
|---------|-----------------|
| Non-commutative fold on unordered data | `ValidCommutativityFor<O>`: NoOrder input → fold MUST prove commutativity |
| Non-idempotent fold on duplicated data | `ValidIdempotenceFor<R>`: AtLeastOnce input → fold MUST prove idempotency |
| Scan on unordered input | `O: IsOrdered`: scan requires TotalOrder input |
| Enumerate on unordered input | `O: IsOrdered`: enumerate requires TotalOrder input |
| Sort/difference on incomplete data | Bounded input enforced by type |

**If it compiles, these anomalies cannot occur.**

---

## Slide 6: What Hydro's Types Do NOT Enforce

The type system does **not** track:

1. **Batch nondeterminism** — `nondet!()` on batch boundaries means different replicas
   group elements into different ticks. The type says `Bounded` but contents vary.

2. **Fake ordering assertions** — `assume_ordering(nondet!())` claims TotalOrder
   but the actual order is nondeterministic. Downstream operators trust the type.

3. **Fake retry assertions** — Similar strengthening of ExactlyOnce.

These create a **gap between the type and reality** that our analysis detects.

---

## Slide 7: The Analysis — Three Nondet Flags

We track three flags through the dataflow graph:

| Flag | Set by | Meaning |
|------|--------|---------|
| `ordering_nondet` | `ObserveNonDet` that strengthens NoOrder→TotalOrder | Actual order is nondeterministic despite type |
| `retry_nondet` | `ObserveNonDet` that strengthens AtLeastOnce→ExactlyOnce | Duplicates may exist despite type |
| `batch_nondet` | `Batch` node with Unbounded input | Tick contents differ across replicas |

---

## Slide 8: What Resolves Each Flag

| Flag | Resolved by | Why |
|------|-------------|-----|
| `ordering_nondet` | Commutative fold (inferred from NoOrder input type) | Same result regardless of element order |
| `retry_nondet` | Idempotent fold (inferred from AtLeastOnce input type) | Duplicates don't change result |
| `batch_nondet` | **Scan** (the only associative operator) | Same accumulated state regardless of partitioning |

**Key insight:** Commutativity and idempotency are enforced by the type system.
Only associativity (scan) is a semantic property we check.

---

## Slide 9: What Happens When Flags Are Unresolved

| Unresolved flag | At fold without matching property | At sink |
|-----------------|-----------------------------------|---------|
| `ordering_nondet` | → **INCONSISTENT** (fold can't handle it) | N/A (type prevents reaching sink) |
| `retry_nondet` | → **INCONSISTENT** (fold can't handle it) | N/A (type prevents reaching sink) |
| `batch_nondet` | Propagates through fold | → **LOCAL** |

---

## Slide 10: Level Caps

Some operators cap the maximum achievable consistency:

| Operator | Cap | Reason |
|----------|-----|--------|
| c+i fold (NoOrder+AtLeastOnce input) | CONVERGENT_LATTICE | Output is a lattice value, not a sequence |
| c-only fold (NoOrder+ExactlyOnce input) | CONVERGENT_MULTISET | Tolerates reordering but not duplicates |
| KeyedStream→Stream conversion | PER_KEY_SEQ | Keys interleave nondeterministically |

---

## Slide 11: Final Label Computation

```
sink_type_level = level from output type:
    TotalOrder + ExactlyOnce  → SEQ_CONSISTENT
    TotalOrder + AtLeastOnce  → CONVERGENT_SET
    NoOrder + ExactlyOnce     → CONVERGENT_MULTISET
    NoOrder + AtLeastOnce     → CONVERGENT_SET

final_label = 
    if INCONSISTENT detected     → INCONSISTENT
    if batch_nondet at sink      → LOCAL
    else                         → min(max_level_cap, sink_type_level)
```

---

## Slide 12: Example — Local KVS (INCONSISTENT)

```
source → batch(nondet!) → all_ticks → merge_unordered
       → assume_ordering(nondet!) → scan(string concat)
```

- `assume_ordering(nondet!)`: sets `ordering_nondet` (NoOrder→TotalOrder)
- `scan`: order-sensitive, not commutative → **INCONSISTENT**

**Fix:** Use a commutative fold (e.g., lattice merge) instead of scan.

---

## Slide 13: Example — Replicated KVS (CONVERGENT_LATTICE)

```
source → network(gossip) → batch(nondet!) → fold(max, c+i)
```

- `batch` on Unbounded: sets `batch_nondet`
- `fold` input is NoOrder → commutative (type enforced) → clears `ordering_nondet`
- `fold` is c+i → caps to CONVERGENT_LATTICE
- `batch_nondet` propagates through fold → **LOCAL**?

Wait — in practice the fold is inside a cycle and the lattice converges.
The cycle fixpoint resolves batch_nondet over time.

---

## Slide 14: Example — MicroDB Journal (SEQ_CONSISTENT)

```
source → batch(nondet!) → all_ticks → scan(process_journal)
```

- `batch` on Unbounded: sets `batch_nondet`
- `scan`: associative → clears `batch_nondet`
- Output: TotalOrder + ExactlyOnce → **SEQ_CONSISTENT**

**The scan absorbs batch nondeterminism.** Different batch partitionings
produce the same accumulated state.

---

## Slide 15: The Tool — `hydro-coord`

```bash
# Generate IR from any Hydro program
cargo run --example my_app -- --graph ir -o app.json

# Run consistency analysis
hydro-coord app.json

# Verbose: see proof trace and fix suggestions
hydro-coord -v app.json
```

Output:
```
  ✓ client_responses: CONVERGENT_LATTICE (goal: Lattice)
  ✗ write_cache: INCONSISTENT (goal: —)
      ↳ Prefix → SEQ_CONSISTENT, blocked by: (7) fold_keyed: non-commutative
         fold with ordering nondeterminism upstream
```

---

## Slide 16: Architecture

```
┌─────────────────┐     ┌──────────────┐     ┌─────────────────┐
│  Hydro Program  │────▶│  IR JSON     │────▶│  hydro-coord    │
│  (Rust + Hydro) │     │  (--graph ir)│     │  (standalone)   │
└─────────────────┘     └──────────────┘     └─────────────────┘
                                                      │
                              ┌────────────────────────┘
                              ▼
                    ┌─────────────────────┐
                    │  Consistency Report  │
                    │  • Per-sink labels   │
                    │  • Proof traces      │
                    │  • Fix suggestions   │
                    └─────────────────────┘
```

Rules are defined in `rules.yaml` — single source of truth, auditable.

---

## Slide 17: What's Proven vs What's Checked

| Layer | What it does | When |
|-------|-------------|------|
| **Hydro type system** | Prevents ordering/retry anomalies | Compile time |
| **hydro-coord analysis** | Detects batch nondeterminism, fake assertions | Post-compile (on IR) |
| **Hydro simulator** | Confirms anomalies with concrete counterexamples | Test time |

Three layers of defense. The analysis is the middle layer —
catches what types miss, confirmed by simulation.

---

## Slide 18: Summary

1. **Three sources of nondeterminism:** ordering, multiplicity, batching
2. **Three algebraic resolvers:** commutativity, idempotency, associativity
3. **Hydro types handle ordering + multiplicity** (compile-time enforcement)
4. **Our analysis handles batching** (the only gap in the type system)
5. **Plus:** detects fake assertions (`assume_ordering(nondet!())`)
6. **Result:** per-sink consistency labels with actionable fix suggestions
