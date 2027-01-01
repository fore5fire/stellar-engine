# Determinism: what "same inputs -> same f64 state" means for stellar-physics

- **Status:** Research / audit (no code changes). Baseline: current `main`
  (v0.1.0 + uncommitted v0.2 work-in-progress files present in the tree).
- **Inputs read:** `docs/PLAN-v0.2.md` §2.4, `docs/adr/0007-snapshot-schema.md`,
  `docs/adr/0006-contacts-and-attachments.md` §3, `docs/research/networking.md` §2,
  `crates/stellar-physics/src/{integrator,force,world,body,lib,collision}.rs`,
  `crates/stellar-demo/src/{main,system}.rs`, workspace + crate `Cargo.toml`s.
- **Question:** For which inputs, on which machines, and to what precision
  does re-running the simulation reproduce the same `f64` state — and what
  must change before replay / multiplayer desync detection can rely on it?

## 0. Verdict (read this first)

**The kernel core is bitwise-deterministic on the same binary and CPU target,
given the same initial `Vec<Body>` (same order), `StepConfig`, fixed `dt`, and
the same per-substep `external_accel` sequence.** Fixed-step Yoshida-4 with
precomputed literals, an index-ordered symmetric pair loop, and a
bitwise-validated acceleration cache all support this, and
`cached_step_matches_uncached_bitwise` already proves the cache is a pure
optimisation.

**Everything around that core is not yet deterministic in the sense §2.4
needs:**

1. There is **no snapshot/replay code at all**, `StepConfig` does not derive
   serde, and `serde_json` is enabled **without** `float_roundtrip` — so the
   JSON f64 round-trip guarantee §2.4/ADR-0007 assume is currently false
   (see §5). This is the single largest gap.
2. The **live demo is not a function of a recordable input stream**: substep
   count comes from a wall-clock accumulator (`Time::delta_secs()`), thrust
   is sampled from `ButtonInput` once per *frame* and applied with an `f32`
   `Quat` attitude, and backlog is silently dropped at 8 000 substeps/frame.
   Two runs with identical key presses at different frame rates diverge.
   Replay must therefore bypass the demo loop and drive `PhysicsWorld::step`
   from a per-substep input log (§7).

**Not claimed, and not true today:** bitwise equality across machines,
architectures, compiler versions, or build targets. Generation of the demo
system uses `ln`/`exp` (libm), and any future `-C target-cpu=native` /
parallel reduction would change rounding (§4, §6). Cross-platform equality
is, at best, *tolerance* equality over short horizons, and even that degrades
exponentially in chaotic N-body systems (§8).

Determinism is therefore a **same-binary, same-target, fixed-input-sequence**
contract, plus a **tolerance/invariant contract** for everything else. The
rest of this document makes both precise and auditable.

---

## 1. Fixed-step Yoshida: sound, with one caveat about where the step comes from

### What is already right

- **Precomputed literals.** `W1`, `W0`, `KICK1`, `KICK2` in `integrator.rs`
  are decimal literals, not computed via `powf` at runtime. The only `powf`
  calls are in the `yoshida_weights` test itself. The hot loop does no
  transcendentals at all: only `+`, `*`, `/`, `sqrt` (in `force.rs`) and
  `glam::DVec3` arithmetic.
- **Fixed substep.** `PhysicsWorld::step(dt, &config)` is a pure function of
  `(bodies, dt, config, accel_cache)`; `kick`/`drift` compute
  `scale = fraction * dt` once per kick/drift and iterate `bodies` in `Vec`
  order. `external_accel` is included in every kick (fractions sum to 1) and
  zeroed only after the whole step, so impulse is exactly `a_ext * dt`.
- **Cache is bitwise-safe.** `AccelCache::is_valid_for` requires the
  softening to match and every cached position to compare `==` (bitwise for
  non-NaN `f64`) to the current position; `#[serde(skip)]` on the world
  means a loaded world starts cold and recomputes. The test
  `cached_step_matches_uncached_bitwise` (both integrators, 200 steps)
  proves warm == cold exactly.

### The caveat: `dt` and the number of steps are decided outside the kernel

The demo uses `SUBSTEP = 1.0` s, but *how many* substeps run in a frame is
`accumulator += time.delta_secs() as f64 * warp` followed by a drain loop
capped at `MAX_SUBSTEPS_PER_FRAME = 8_000`, after which the remainder is
discarded (`accumulator = 0.0`). `delta_secs()` is `f32` wall-clock time.
Consequences:

- Substep count is frame-rate-dependent; a paused/hitched frame changes the
  simulation, not just the presentation. This is correct for a live game and
  wrong for replay. Replay must count substeps explicitly (§7), never
  re-derive them from wall clock.
- `PhysicsWorld::sim_time_s += dt` accumulates `f64` rounding per step;
  it is deterministic given the same step count, but comparing `sim_time_s`
  across runs with different step counts is meaningless. Prefer
  `step_count` (integer) as the replay clock; treat `sim_time_s` as derived.

---

## 2. Pairwise force summation: index-ordered, single-threaded, platform-stable *by construction*

`compute_accelerations` (`force.rs`) is the heart of the determinism claim:

```rust
for i in 0..n {
    for j in (i + 1)..n {
        let d = bj.position - bi.position;
        let dist2 = d.length_squared() + eps2;
        let inv = 1.0 / (dist2 * dist2.sqrt());
        let si = G * bj.mass * inv;
        let sj = G * bi.mass * inv;
        acc[i] += d * si;
        acc[j] -= d * sj;
    }
}
```

Properties that make this deterministic:

- **One fixed order.** `acc[i]` receives contributions in strictly increasing
  `j`; `acc[j]` receives them in strictly increasing `i`. `f64` addition is
  not associative, so the order *is* part of the result — but it is fixed by
  the `Vec` order, which is insertion order (`PhysicsWorld::add` appends;
  `next_id` is assigned from a counter). Reordering, sorting, or removing
  bodies differently changes the bits even if the body *set* is unchanged.
  Future merge/remove (ADR-0006) must preserve survivor order and document
  that the post-merge world is a *new* deterministic trajectory, not a
  bitwise continuation of the pre-merge indexing.
- **Symmetric single evaluation.** One `inv` is computed per pair and shared
  by both bodies, so total momentum is conserved to roundoff. This also
  halves the rounding surface: there is no second, independently-rounded
  evaluation of the same pair.
- **IEEE basic ops only.** Subtraction, `length_squared` (sum of squares),
  `sqrt`, division, multiplication, addition. `sqrt` and the basic ops are
  correctly rounded by IEEE 754 on every conforming target, so the *same
  instruction sequence* gives the same bits on x86-64 and AArch64. There is
  no `powf`/`exp`/`sin` in the force loop to expose libm differences.
- `potential_energy` uses the same `i < j` order; it is diagnostic only, but
  keep it ordered so energy-drift tests are themselves reproducible.

### Parallel reduction would break this — do not add it casually

The current loop is single-threaded (no `rayon`, no threads anywhere in
`stellar-physics`; `Cargo.lock` only pulls parallelism in transitively via
Bevy). If force evaluation is ever parallelised (the GPU-forces trigger in
`docs/research/gpu-forces.md` is the v0.3 decision point), a naive
partition/accumulate or atomic accumulation changes the summation order per
pair and per run, and `acc[j]` updates from different `i` would race. That
produces different bits *run-to-run on the same machine*, which is strictly
worse than a cross-platform difference. Parallelism that preserves bitwise
equality is possible only with a fixed scheme, e.g.:

1. Partition pairs into a fixed set of shards by index ranges;
2. Each shard accumulates into **private** `Vec<Vec3d>` buffers (no atomics);
3. Merge shard buffers into the result in fixed shard order, per body.

Anything else (dynamic scheduling, `par_iter` reductions, atomics) must be
treated as switching the simulation into *tolerance* mode (§8), with the
bitwise replay tests explicitly re-scoped. This matches ADR-0006/0007:
"no parallel reduction in the step/contact loop". Floating-point
non-associativity in parallel reductions is the classic reproducibility
hazard — see Collange et al., *Numerical reproducibility for the parallel
reduction on multi- and many-core architectures*, ParCo 2015
(https://doi.org/10.1016/j.parco.2015.09.001) and Ahrens, *Algorithms for
Efficient Reproducible Floating Point Summation* (ACM, 2020).

---

## 3. HashMap iteration: none in production paths — but the trap is armed

Grep of `crates/stellar-physics/src` (and the demo) for hash collections:

| Site | Use | Deterministic? |
|---|---|---|
| `collision.rs` `CollisionGrid.cells: HashMap<CellKey, Vec<usize>>` | Lookup only: `cells.get(&(cx, cy, cz))` | **Yes, by construction.** See below. |
| `collision.rs` `query`: `HashSet<usize> seen` | Dedup membership only | **Yes.** Only `insert` is called; never iterated. |
| `collision.rs`, `system.rs`, `main.rs` tests | `HashMap`/`HashSet` for counting / duplicate-name checks | Test-only; no state feeds back. |
| Engine (`stellar-engine`) | None | — |

Why the grid is safe despite `HashMap`'s randomised `RandomState` (a fresh
random seed per map instance, so iteration order varies per process):

1. `build` inserts bodies in `Vec` order, cell by cell, in nested
   `min..=max` loops — insertion order is fixed (and irrelevant, since only
   lookups are used).
2. `query` walks cells in DDA traversal order with deterministic neighbour
   offsets (`-neighbour..=neighbour` on each axis).
3. Candidates are then **`sort_unstable()`d by body index** (indices are
   unique, so the sort is a total order and the result is deterministic
   regardless of discovery order) and filtered sequentially.
4. `earliest_impact` keeps the first candidate on a strict `<` tie-break,
   i.e. the lowest-index body — again deterministic.

**The trap:** this safety depends on the final sort and on never iterating
`cells.values()`/`keys()`. A future change that builds a candidate list by
iterating the map, or that treats a `HashMap` as a serialised container, or
that sums accelerations by iterating a map, will produce run-to-run
nondeterminism that same-process tests will *not* catch (the seed is per
process). Rules, already binding in ADR-0006/0007 and worth a CI grep gate:

- New physics state containers: `Vec` (ordered) or `BTreeMap` (sorted
  keys). Never `HashMap`/`HashSet` in a stepping, contact, attachment, or
  serialisation path.
- If a hash lookup is genuinely needed, the output must pass through a
  fixed-order step (sort by stable index/id) before it can influence state.
- At least one determinism test must run the same script in **two separate
  processes** (see §7) — in-process double-runs share nothing about
  `RandomState`, but they also cannot catch a regression that only shows
  when the hash seed changes. Actually they *can*, since each `HashMap`
  gets a fresh seed — but a two-process test makes the intent explicit and
  also catches build-flag and environment differences.

---

## 4. Build flags: no fast-math, no `target-cpu` — keep it that way

Workspace `[profile.release]`: `opt-level = 3`, `lto = "thin"`,
`codegen-units = 1`, `strip = "symbols"`; `[profile.dev]`: `opt-level = 1`.
There is **no** `target-cpu`, no `[target.*]` table, no `RUSTFLAGS`, no
`-C llvm-args=-ffast-math`, and no `target_feature` attributes anywhere in
the workspace. `~/.cargo/config.toml` sets only an `sccache` wrapper. Local
`rustc` is 1.98.1 / LLVM 22.1.8 on `x86_64-unknown-linux-gnu`.

Why this matters:

- **No reassociation / fast-math.** Rust's floating-point semantics follow
  IEEE 754 (RFC 3514,
  https://rust-lang.github.io/rfcs/3514-float-semantics.html); without
  fast-math flags LLVM must not reassociate additions/multiplications or
  drop NaN checks. `lto = "thin"` + `codegen-units = 1` affect inlining and
  vectorisation opportunities, not rounding rules. `opt-level = 3` alone
  does not license reassociation.
- **No FMA contraction by default.** The `contract` fast-math flag allows
  `a * b + c` to be fused into a single-rounding `fma` (LLVM LangRef:
  https://github.com/llvm/llvm-project/pull/187340). Nothing in the hot
  loop calls `mul_add`, and the x86-64 baseline target (SSE2 only, no
  `+fma`) cannot emit FMA instructions anyway. The danger is a future
  `-C target-cpu=native` or `+fma` build: then `acc[i] += d * si` and
  `body.velocity += (*a + external) * scale` could be fused *only if* the
  compiler is permitted to contract — which the current flag set does not
  permit. **Pin the rule:** physics builds must not set `target-cpu=native`
  or any `target-feature` that changes FP instruction selection; record the
  target triple in every snapshot/replay header (§7). If `target-cpu` is
  ever needed for Bevy/render, split it: build `stellar-physics` with the
  baseline target.
- **NaN payloads are not a contract.** RFC 3514 explicitly makes no
  guarantees about NaN sign/payload bits. Never hash or compare raw NaN
  bits; validate finiteness before hashing (§9) and treat any non-finite
  state as an error, not a value.
- **wasm32** has `f64` but its libm (`compiler-rt` soft-float for
  transcendentals) differs from glibc's. That only affects *generation*
  (§6) and any future transcendental in the hot loop — which there must
  not be. PLAN §2.4's "no platform-dependent transcendentals in the hot
  loop" is currently satisfied.

---

## 5. Serde float formatting: the §2.4 guarantee is not yet wired up

Current state, verified by grep:

- `Body`, `PhysicsWorld`, `AccelCache` derive `Serialize`/`Deserialize`;
  `glam` is enabled with the `serde` feature. `PhysicsWorld::next_id` is a
  private field but serde's derive serialises it within the crate — the
  `ids_stable_across_save` test must prove it, it does not currently exist.
- **`StepConfig` derives only `Clone, Debug`** — it is not serialisable
  today. ADR-0007 requires adding the derive (additive, no field change).
- **No snapshot code exists** (`snapshot.rs` is unimplemented; `serde_json`
  is a dependency of `stellar-demo` only and is used nowhere in `.rs`
  files).
- **Workspace `serde_json = "1"` has no `float_roundtrip` feature.**
  This is the substantive problem. `serde_json`'s default parser is
  *best-effort*: it reconstructs a float by multiplying/dividing a
  significand by table powers of ten (`de.rs::f64_from_parts`,
  `#[cfg(not(feature = "float_roundtrip"))]`). That is not correctly
  rounded and does not round-trip every `f64` — the upstream bug report
  documents `122.416294033786585` parsing to a different value
  (https://github.com/serde-rs/json/issues/707). The `float_roundtrip`
  feature switches parsing to `lexical`'s correctly-rounded parser
  (https://lib.rs/crates/serde_json/features — "ensure that they maintain
  accuracy when round-tripped through JSON", ~2× slower parsing, irrelevant
  at ~250 bodies). Serialisation already emits shortest round-trip values
  via `ryu`, so enabling the feature makes `parse(format(x)) == x` bitwise
  for all finite `f64`, including subnormals and `-0.0`.

Required before any §2.4 acceptance test can pass:

1. `serde_json = { version = "1", features = ["float_roundtrip"] }` in the
   workspace (feature unification makes it apply to every crate).
2. `#[derive(Serialize, Deserialize)]` on `StepConfig`.
3. A corpus test through the *real JSON text path* (not `serde_json::Value`)
   over edge values: `-0.0`, `±1e308`, `±1e-308`, subnormals
   (`5e-324`), `1e9` with low mantissa bits set, and values from a live
   1000-step run — asserting `to_bits()` equality. ADR-0007 §4 specifies
   this; it is the guard against a future serde_json bump regressing the
   guarantee.
4. Save-side rejection of non-finite `f64` (`serde_json` writes them as
   `null`, which then fails to load — fail loudly at save instead).
5. Save only at substep boundaries, where `external_accel` is zero by
   construction (integrator consumes it); force it to zero on load as
   defence in depth. Never serialise `Transform`/`FrameOrigin`/f32 render
   state.

Note `AccelCache` needs no serialisation: it is `#[serde(skip)]`, and the
cold recompute is proven bitwise-identical (§1).

---

## 6. RNG: integer-only where it counts, transcendentals where it doesn't (yet)

- `crates/stellar-demo/src/system.rs`: a private `xorshift64*` (`Rng`),
  fixed `SEED = 42`, integer-only state update (shifts, xor,
  `wrapping_mul` by `0x2545_F491_4F6C_DD1D`), `next_f64` takes the top 53
  bits and divides by `2^53` (exact). `range` is pure arithmetic. **This
  part is bit-for-bit reproducible on any platform.**
- The exception is `range_log`, which uses `ln`/`exp`. Those are libm
  functions; their last-ulp behaviour is not guaranteed across glibc /
  musl / compiler-rt / wasm. So *generated* initial conditions are
  bitwise-reproducible on the same binary/libm only. Since generation runs
  once per process and is not part of stepping, the practical fix is: keep
  the seed + content-spec version in the snapshot header (ADR-0007), and
  prefer integer-only mappings (exponential via bit manipulation or
  precomputed tables) if log-uniform draws ever need to become portable.
  The physics itself never calls this RNG.
- The RNG state is a **local** in `build_pocket_system` and is discarded.
  There is no post-generation randomness in the physics path, no
  `rand`/`thread_rng` in any crate (only transitive Bevy deps in
  `Cargo.lock`), and the second xorshift implementation in
  `collision.rs` tests is test-only with a fixed seed. If gameplay ever
  draws randomness after load, its `u64` state must become explicit,
  serialised state (ADR-0007's `saved_rng_state`), drawn in a fixed order,
  never from `thread_rng`. Zero state is illegal for xorshift; `Rng::new`
  already guards it — a load path must reject a saved zero, not fix it.

---

## 7. Replay-test design: an input log of thrust intents per substep

Goal: reproduce `PLAN-v0.2.md` §2.4 `replay_determinism` (1000 fixed
substeps from a snapshot, bitwise) as a *scripted, headless* test that does
not depend on Bevy, a window, or wall clock.

### Log format

A versioned, text (JSON or line-delimited) log:

```
header: {
  format: "stellar-replay", version: 1,
  binary: "<git sha + cargo --version + target triple>",   // §4 pin
  content: { spec_version, seed: 42 },
  step:    { integrator: "Yoshida4", softening: <f64> },
  dt: 1.0,                       // fixed; never derived from Time
  initial: <snapshot envelope>   // or a build function name + seed
}
records: [                       // one per substep, in order
  { step: 0, ship_external_accel: [x, y, z] },   // f64, bit-exact
  ...
]
checkpoints: [ { step: 100, state_hash: <128-bit> }, ... ]   // optional
```

Recording the **resolved `external_accel` (f64)** rather than key states is
deliberate: it captures the effect of the `f32` `Quat` attitude and boost
multiplication exactly, without replaying Bevy input. A parallel
"intent" field (`{ keys: bitmask, boost: bool, orientation_bits: [u32;4] }`)
may be logged for human debugging, but the runner must apply
`ship_external_accel` directly and ignore the intent fields. Every other
body's `external_accel` is zero; the log may assert that rather than repeat
it. Events that mutate state outside `world.step` (respawn on impact,
future contact/attachment) must be logged as explicit records with the
step at which they fired — in v0.1 `respawn_on_impact` runs after each
substep, so the runner either reproduces that call verbatim or the log
records the respawn and the runner applies it; mixing the two is a bug
source. Once ADR-0006's contact layer lands, events become physics-owned
and the log needs only inputs.

### Runner and assertions

1. Build/load the initial world once; step with `world.step(dt, &config)`,
   setting the ship's `external_accel` from each record before the step.
2. Run the script **twice from the same initial state in one process** and
   compare `to_bits()` of every `Body` field, the ordered `BodyId` list,
   `next_id`, `step_count`, `sim_time_s`, and `StepConfig` — no tolerance.
3. Run **once more after a serialise→load mid-run** (save at step 500,
   reload into a fresh world, continue) and require bitwise equality with
   the uninterrupted run. This is the §2.4 test.
4. Run the same log in a **separate process invocation** (a `#[ignore]`d
   test or a `--replay` CLI mode) and compare checkpoint hashes — catches
   `RandomState`, environment, and build-flag drift.
5. Script coverage: no thrust, single-axis, diagonal (normalisation path),
   boost on/off, thrust held for many substeps (the frame-hold case), and
   a thrust-free segment so the gravity-only trajectory is exercised.

### State hash

For checkpoints and desync detection (§9), define one canonical hash over
authoritative state only: iterate `bodies` in `Vec` order; feed `id.0`,
`kind` discriminant, and `to_bits()` of `mass`, `radius`, `position.{x,y,z}`,
`velocity.{x,y,z}`, `external_accel.{x,y,z}`; then `next_id`, `step_count`,
`sim_time_s` bits. Use two independent 64-bit hashes (e.g. FNV-1a with
different offsets, or SHA-256 truncated if a digest dependency is ever
added — none exists today) for a 128-bit value; FNV collisions are
acceptable for *detection* during development but the design should not
pretend they are cryptographic. Validate all inputs are finite before
hashing (NaN payloads are unspecified, §4). Render state, `FrameOrigin`,
`AccelCache`, and `PerfStats` are excluded by construction.

---

## 8. "Bitwise" vs "tolerance": definitions for tests

| Term | Definition | Where it applies |
|---|---|---|
| **Bitwise** | `f64::to_bits()` equality on every authoritative field, ordered `Vec`, ids, counters; `-0.0 != +0.0`; no NaN allowed. | Same binary + target triple + feature set; snapshot round-trip; replay of the same log; cold vs warm cache. The only definition §2.4 acceptance uses. |
| **Near-bitwise / ULP** | Report max ULP difference and count of differing bits per field. Diagnostic only — never a pass criterion. | Debugging a bitwise failure; measuring the effect of a proposed change (e.g. parallel force) before deciding it is acceptable. |
| **Tolerance** | Field-wise bound, e.g. `|Δpos| <= atol + rtol * max(1, |pos|)` with `rtol` stated per test, plus *invariants* (momentum, energy, angular momentum). | Cross-platform / cross-compiler comparisons; long-horizon physics accuracy (existing tests: radius drift `< 1e-6`, energy `< 1e-8`/`1e-6`, momentum `< 1e-3` absolute). |
| **Invariant** | Bounded quantities that must hold regardless of rounding: total momentum (no thrust), energy boundedness for symplectic stepping on bound systems, finiteness, no overlaps in the soak. | Fuzzing (§10); the 2-hour soak. |

Two cautions:

- **Chaos caps tolerance horizons.** The pocket system (binary + 254 bodies)
  is chaotic: a 1-ulp difference grows exponentially, so a cross-platform
  run that agrees to `1e-9` relative at step 100 will diverge macroscopically
  long before step 100 000. Tolerance tests must state their horizon; for
  long runs compare invariants and distributions, not pointwise state.
- **Bitwise equality is necessary, not sufficient.** A bug that is
  deterministic (wrong sign in a kick, say) replays bitwise. Physics
  correctness still needs the analytic tests (figure-8, vis-viva, energy
  boundedness) that already exist.

---

## 9. Desync detection for future multiplayer

`docs/research/networking.md` §2 already rejects lockstep for Stellar:
cross-machine f64 bitwise equality is not achievable, and the design is
server-authoritative with clients receiving *quantized, render-only*
snapshots. Desync detection therefore has two distinct jobs, and conflating
them is the main risk:

1. **Client vs server (expected, by design).** Clients do not simulate
   authoritatively; they interpolate quantized snapshots. "Desync" here
   means *staleness/skew*: compare `server_step`/`applied_seq` in the
   snapshot against the client's last applied step, and flag when the
   client is more than a bounded number of steps behind or a snapshot is
   out of order. Quantized wire snapshots must **never** feed back into
   simulation state (networking.md D4: wire snapshot ≠ save snapshot).

2. **Peer vs peer in a future deterministic mode (if lockstep is ever
   reconsidered).** Only then do §7's hashes become a wire protocol:
   - Precondition: identical binary hash, target triple, and content
     digest (`content_digest` in networking.md) — refuse to play otherwise.
   - Every client applies the same per-substep input log (fixed input
     delay); each computes the §7 state hash every K substeps (K = 30 or
     100) and exchanges the 16-byte hash.
   - First hash mismatch ⇒ desync: bisect by exchanging hashes at finer
     cadence from the last agreed checkpoint to find the first divergent
     substep, then resync from a server-authoritative **full f64 save
     snapshot** (not a wire snapshot) and replay inputs from that
     checkpoint. Never resync by sending only the hash.
   - The RNG word, `step_count`, and `next_id` are part of the hashed
     state (§7), so an RNG or spawn-order divergence is detected at the
     same cadence.

Given the lockstep rejection, the realistic v0.2+ deliverable is job 1
(sequence/skew detection) plus the state-hash helper from §7, kept in
`stellar-physics` so a future deterministic mode can reuse it verbatim.

---

## 10. Fuzz plan

No fuzzing dependency exists (`cargo-fuzz`/`proptest` are not in the
workspace). The plan therefore uses the existing pattern — a seeded
xorshift generator in the test module (as `collision.rs` already does) —
so a failing case is reproducible from a printed seed. All fuzz tests live
in `stellar-physics` (headless, no Bevy).

### Generators

- **Initial conditions:** `N ∈ [2, 32]` bodies (plus an occasional
  pocket-scale `N = 254` case). Masses log-uniform `1e9..1e30` kg, radii
  `1..1e7` m, positions on a shell `1e8..1e9` m with enforced minimum
  separation `> r_i + r_j` (or `eps > 0` if separation cannot be enforced),
  velocities = circular-orbit speed about the total mass × factor in
  `[0, 1.5]` (covers bound and unbound), random directions.
- **Parameters:** `softening ∈ {0 (separated only), 1, 0.5 * min_radius}`,
  `dt` = orbital period / 500 (computed via vis-viva), integrators
  Yoshida-4 and Leapfrog2.
- **Thrust:** random per-substep `external_accel` from a small set
  (zero, ±axis, diagonal, boost) — but energy assertions only on
  thrust-free segments, since thrust legitimately does work.
- **Edge cases:** near-coincident bodies with `eps > 0`, grazing
  separations, relative speeds `0.99c` and `1e-6c`, mass ratio `1e21`,
  `-0.0` components, subnormal positions.

### Assertions (every case, every check interval)

1. **No NaN / Inf:** every `position`/`velocity` component `is_finite()`.
2. **Momentum conserved** (thrust-free): `|p - p0| <= 1e-9 * |p0|` scaled
   (the existing `momentum_is_conserved` test uses an absolute `1e-3` bound
   suitable only for its 2-body fixture; fuzz needs a scale-aware bound).
3. **Energy bounded** (thrust-free, bound systems): max relative drift
   `< 1e-6` over 200 periods for 2-body cases (matching
   `eccentric_orbit_energy_and_angular_momentum_bounded`); for chaotic
   many-body cases assert no *secular* blow-up over the short horizon
   (`< 1e-3` over ≤ 1000 steps) and record the maximum — a failure is a
   real signal, not a tolerance to widen silently.
4. **Replay-duplicate bitwise:** run the same seed twice; states must be
   bitwise identical. This catches accidental nondeterminism (hash
   iteration, threads) that invariant checks would miss.
5. **Pair symmetry:** `compute_accelerations` on a 2-body state matches the
   analytic `G*m/r^2` to `1e-12` relative, and `acc[0]`/`acc[1]` are
   exact negatives up to the shared-`inv` construction.

### Tiers

- **CI (fast):** 200 seeds × 50 steps, every `cargo test -p stellar-physics`.
- **Ignored soak:** 20 seeds × 10 000 steps, run in release on demand
  (`-- --ignored`), alongside `stability_2h`.
- **Nightly/manual:** 254-body pocket system with a recorded thrust script
  (from §7), 10 000 steps, checkpoint hashes compared against the
  previous passing run on the same machine/binary.

On failure, print the seed, `dt`, softening, integrator, step index, and
the offending body so the case can be replayed as a fixed regression test.
Shrinking is manual: reduce `N` by halving and re-run until the failure
persists — no automatic shrinker is in scope.

---

## 11. Risk register (ranked)

| # | Risk | Status today | Severity |
|---|---|---|---|
| 1 | `serde_json` without `float_roundtrip` silently breaks f64 round-trip; `StepConfig` not serialisable; no snapshot code | **Present** | High — blocks all of §2.4. Fix is small (§5 steps 1–2). |
| 2 | Live input path (wall-clock accumulator, per-frame key sampling, `f32` attitude) is not a recordable input stream | **Present** | High — replay must bypass the demo loop (§7). Acceptable for v0.1 gameplay; must not be mistaken for a simulation contract. |
| 3 | `ln`/`exp` in generation make initial conditions libm-dependent | Present (generation only) | Medium — same-binary fine; pin seed/spec version in snapshots. |
| 4 | Future `-C target-cpu=native` / `+fma` or parallel force reduction changes rounding | Not present (no flags, no threads) | Medium — prevent by rule (§4, §2); re-scope tests if ever adopted. |
| 5 | `HashMap` in `CollisionGrid` is safe only because of the final sort | Present, guarded | Low — add the two-process determinism test (§3) and a grep gate. |
| 6 | Chaotic amplification makes cross-platform tolerance tests horizon-limited | Inherent | Low — state horizons explicitly (§8). |

## Sources

- Yoshida, M. (1990) — integrator coefficients; verified in-code by
  `yoshida_weights` against `powf` evaluation.
- Rust RFC 3514, *Float semantics* — IEEE 754-2008 baseline, no NaN
  payload guarantees: https://rust-lang.github.io/rfcs/3514-float-semantics.html
- LLVM `contract` fast-math flag semantics (contraction to FMA):
  https://github.com/llvm/llvm-project/pull/187340 and
  https://discourse.llvm.org/t/rfc-fast-math-flags-semantics-contract/84478
- `serde_json` `float_roundtrip` feature (correctly-rounded parsing via
  `lexical`): https://lib.rs/crates/serde_json/features ;
  round-trip failure without it: https://github.com/serde-rs/json/issues/707
- Collange, Defour, Graillat et al., *Numerical reproducibility for the
  parallel reduction on multi- and many-core architectures*, ParCo 2015:
  https://doi.org/10.1016/j.parco.2015.09.001
- Ahrens, *Algorithms for Efficient Reproducible Floating Point Summation*,
  ACM 2020: https://dl.acm.org/doi/fullHtml/10.1145/3389360
- Project contracts: `docs/PLAN-v0.2.md` §2.4; `docs/adr/0007-snapshot-schema.md`;
  `docs/adr/0006-contacts-and-attachments.md` §3; `docs/research/networking.md` §2.
