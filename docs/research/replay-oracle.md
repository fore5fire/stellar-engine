# Replay oracle

- **Status:** Proposed research specification; no implementation.
- **Basis:** `docs/research/determinism.md` §§5, 7–9; `docs/adr/0007-snapshot-schema.md` §§1–4; `docs/research/networking.md` §2.
- **Goal:** turn a fixed input sequence and an initial f64 snapshot into an automated, headless pass/fail oracle for deterministic replay, snapshot continuity, and future desync diagnosis.

## 1. Contract and scope

The oracle proves that, **for the same binary, target triple, compiler/profile, content digest, and initial authoritative state**, replaying the same records produces bitwise-identical authoritative state. It does not prove cross-platform bitwise determinism, physics correctness, or rendering equivalence.

Bitwise means exact integer equality for ids, counters, enums, strings, and ordered collections, and `f64::to_bits()` equality for every floating-point field. Thus `-0.0 != +0.0`; tolerances, ULP comparisons, and approximate snapshot equality are diagnostics only, never acceptance criteria. Every actual or expected physics float must be finite before hashing; NaN payloads are not comparable.

Replay is headless and advances exactly one explicit substep per record. It must not use `Time::delta_secs()`, a frame accumulator, wall-clock input sampling, render state, or an unrecorded random source. It must call the same engine stepping path as the live simulation, including contacts, attachments, and attitudes where enabled; reimplementing physics in the test runner would invalidate the oracle.

## 2. Replay bundle and input log

A replay bundle is a versioned JSON log plus referenced snapshot and golden files. Paths are relative to the log. JSON float handling must use the ADR-0007 `serde_json/float_roundtrip` path.

Example (a one-substep bundle whose initial snapshot is at step 0):

```json
{
  "format": "stellar-replay",
  "version": 1,
  "run_id": "one-step-thrust",
  "environment": {
    "git_sha": "full-commit-sha",
    "rustc": "rustc-version",
    "target": "x86_64-unknown-linux-gnu",
    "profile": "release"
  },
  "content_digest": "sha256-of-physics-rules-and-content-spec",
  "initial": {
    "snapshot_file": "fixtures/initial.json",
    "state_sha256": "64-lowercase-hex-characters"
  },
  "step": {
    "dt": 1.0,
    "substeps": 1,
    "config": { "integrator": "Yoshida4", "softening": 1.0, "pn": false },
    "advance": { "contact": {}, "filter": {} }
  },
  "records": [
    {
      "step": 0,
      "external_accel": [
        { "body_id": 1, "value": [1.0, 0.0, 0.0] }
      ],
      "pre_step": [],
      "post_step": []
    }
  ],
  "checkpoints": [
    {
      "step": 1,
      "state_sha256": "64-lowercase-hex-characters",
      "snapshot_file": "fixtures/final.json"
    }
  ],
  "event_trace_file": "fixtures/events.json"
}
```

The empty `advance` objects above are illustrative; a real bundle must contain the complete typed contact/filter configuration required by the selected stepping path. For contact-free `PhysicsWorld::step`, that configuration is omitted explicitly.

Field rules:

- `initial` is a complete ADR-0007 f64 snapshot at a substep boundary, not merely a seed or generated scene name. The content digest and seed/spec identity are additional compatibility checks.
- `step.config` is the complete `StepConfig`; it must agree with the snapshot. `dt` is fixed and positive. `substeps` is the exact number of records.
- Each record has one unique, contiguous absolute `PhysicsWorld::step_count`, from `initial_step` through `initial_step + substeps - 1`. Missing, duplicate, or out-of-order records are hard errors.
- `external_accel` contains resolved f64 acceleration by `BodyId`, not key states or f32 attitude. Listed bodies receive exactly that value immediately before the step; every unlisted body receives zero. Optional human-readable intent fields are ignored by the runner.
- `pre_step` commands run before acceleration is applied. The engine step runs next. `post_step` commands run immediately after that step and before the next record. Commands must use engine operations and cannot implicitly advance `step_count` or `sim_time_s`. Unknown commands are errors.
- Spawns, respawns, merges, attachments, and other out-of-band mutations are explicit commands. Contact events produced by the engine are outputs to compare, not inputs to re-solve.
- Checkpoints include the final step and normally every 100 steps. Each has a state hash. The final checkpoint must also reference a full golden snapshot; intermediate full snapshots are optional diagnostics.
- `event_trace_file`, when present, contains the exact ordered authoritative event sequence. Event-producing CI scenarios must provide it.

Malformed JSON, unsupported versions, environment/content mismatch, missing required snapshot sections, non-finite values, invalid step boundaries, or missing records fail closed without partially replacing the live world.

## 3. Canonical state and comparison

### 3.1 Canonical state

The oracle hashes a versioned canonical byte encoding of authoritative state, not raw JSON text and not map iteration order. The encoding uses explicit field tags and lengths: fixed little-endian integers, `f64::to_bits()` in fixed x/y/z order, length-prefixed UTF-8 strings, explicit enum discriminants and optional tags, body order exactly as the ordered `Vec`, and maps sorted by stable key (for example `BodyId`).

Covered state includes:

- ordered bodies: id, name, kind, mass, radius, position, velocity, and external acceleration;
- `next_id`, `step_count`, and `sim_time_s` bits;
- complete `StepConfig` and other simulation configuration that can affect future state;
- contact state, attachments/ports/dwell, attitudes, and any post-load RNG state;
- authoritative typed demo sections, while presentation fields remain excluded by their codecs.

`AccelCache`, `Transform`, `FrameOrigin`, camera/interpolation state, LOD/GPU resources, HUD animation, present counters, and `PerfStats` are excluded. Changing only those fields must not change the hash; changing any covered field must.

Hash the canonical bytes with SHA-256 and encode the digest as 64 lowercase hex characters. Hashes provide compact checkpoint comparison; they are not the diagnostic diff format.

### 3.2 Comparison and failure report

At load, verify the initial snapshot hash. At every checkpoint, compare the exact step count first, then canonical state bytes/hash. Compare the ordered event trace when supplied. Finally, deserialize and compare the full golden snapshot field-by-field in deterministic traversal order.

On mismatch, emit a machine-readable report and fail the run. The report contains run id, environment, checkpoint, expected/actual hashes, and the first differing path. For a body float it includes `BodyId`, field name, expected/actual `to_bits()` values in hex, and the referenced artifacts. A hash mismatch without a golden snapshot still fails; the runner must support dumping actual state for later diffing.

No mismatch is waived because the difference is small. Golden files change only through a reviewed intentional-behavior change; CI never auto-updates them.

## 4. Desync detection

There are two distinct protocols; their failures must not be conflated.

### 4.1 Current server-authoritative mode

Clients replicate and interpolate quantized render snapshots and do not authoritatively step the world. Therefore their state is not expected to hash equal to the server's f64 state.

Detect protocol desync using simulation sequence numbers:

- a snapshot with `server_step` older than the last accepted snapshot is out of order: drop and flag it;
- `server_step - client_applied_step > MAX_SKEW_STEPS` is excessive staleness;
- an `applied_seq` regression or a required missing input is a protocol error, not permission to invent input;
- duplicate identical snapshots may be ignored idempotently, while conflicting duplicates are errors.

`MAX_SKEW_STEPS` is a protocol constant with a documented value. Quantized wire snapshots must never be loaded into `PhysicsWorld` or used to “repair” authoritative state.

### 4.2 Future deterministic peer/lockstep mode

Only if lockstep is reconsidered, require identical binary/target/content/rules before play. All peers apply the same per-substep records and exchange canonical state hashes every K steps (initially 30 or 100).

The first hash mismatch marks the first observed desync checkpoint. Peers retain the interval since the last agreed checkpoint, exchange finer-cadence hashes to locate the first divergent substep, and dump the input record and full states on both sides. Recovery uses a server-authoritative, complete f64 snapshot at a substep boundary, followed by the subsequent logged inputs. A hash alone can never drive resync, and a quantized wire snapshot is forbidden. Missing hashes are reported separately as liveness failures rather than mislabeled state divergence.

## 5. Runner and CI integration

The headless runner validates the bundle, loads the initial snapshot transactionally, executes records through the production step path, checks checkpoints/events, and writes a JSON report. It exits nonzero for any mismatch or invalid artifact and supports `--dump-state` for diagnosis.

CI integration:

1. **Pull requests:** run canonicalization unit tests and all committed replay fixtures through `stellar-engine` tests, with an explicit `Replay oracle` step such as `cargo test -p stellar-engine replay_oracle -- --nocapture`. Keep `cargo test -p stellar-physics` as a required gate. Invoke the replay runner in two separate processes for at least one fixture and require identical checkpoint/event reports.
2. **Pinned environment:** pin the replay job's Rust toolchain and target and record git SHA, rustc, target, profile, and content digest. Maintain separate golden manifests per target/profile; never apply a Linux golden to another architecture as a bitwise test.
3. **Platform matrix:** Windows/macOS may run compile checks now, or invariant-only replay with their own reviewed goldens. Cross-target ULP/tolerance reports are diagnostic and have a stated step horizon; they are not bitwise acceptance tests.
4. **Nightly/release:** run release-profile long replays, including the 254-body scenario and 10,000-step soak, in separate processes. Compare against same-environment manifests and retain failure artifacts.
5. **Failure artifacts:** upload the replay log, initial/expected/actual snapshots, canonical diff, event trace, environment, and both process reports. A mismatch, missing checkpoint, non-finite state, or invalid log fails the job.

Bitwise replay remains necessary but not sufficient: analytic orbit/contact tests must still catch deterministic-but-wrong physics.

## 6. Required test cases

| Test | Scenario and assertion |
|---|---|
| `replay_gravity_only_1000` | No thrust; logged replay and direct fixed-step execution match bitwise for 1000 substeps. |
| `replay_thrust_script` | Cover zero, single-axis, diagonal, boost on/off, thrust held across many substeps, and a gravity-only segment; resolved f64 acceleration is applied exactly. |
| `snapshot_roundtrip_bitwise` | Real JSON text round-trip covers every authoritative field, ordered ids, `next_id`, contacts, attachments, attitudes, and authoritative sections. |
| `float_roundtrip_corpus` | Through the real codec, preserve `-0.0`, subnormals, `±1e308`, `±1e-308`, and low-mantissa values around `1e9` by `to_bits()`. |
| `replay_snapshot_reload_mid_run` | Save at step 500, load into a fresh world with a cold cache, and continue; uninterrupted and restored runs match at every checkpoint and finally. |
| `replay_mid_dock_and_post_contact` | Repeat snapshot/replay immediately after contact and while docked; state and ordered contact/attachment events match. |
| `ids_stable_across_save` | After additions, removals, and merges, loaded ids remain valid and `next_id` cannot reuse an id. |
| `separate_processes_match` | Two independent runner invocations produce identical checkpoint hashes and event traces. |
| `canonical_hash_scope` | Presentation/cache changes leave the hash unchanged; each authoritative field, body order, and map-order independence is tested explicitly. |
| `checkpoint_mismatch_locates_field` | Flip one expected position bit; the oracle fails at the correct checkpoint with body id, field, and expected/actual bits. |
| `invalid_bundles_fail_closed` | Reject bad format/version, environment/content mismatch, missing/duplicate/out-of-order records, unknown commands, corrupt/newer snapshots, non-finite values, and non-boundary saves without panic or partial mutation. |
| `client_skew_and_reordering` | Verify stale `server_step`, out-of-order snapshots, and `applied_seq` regressions are flagged; quantized render state never enters simulation. |
| `future_lockstep_bisect_and_resync` | Inject a divergence and verify first-divergent-step localization and recovery from a full authoritative snapshot; this test is gated until that mode exists. |
| `long_soak_replay` | Nightly release run reproduces a recorded 254-body, 10,000-substep script and its event trace. |

## 7. Acceptance

The oracle is accepted when all non-gated tests above pass in CI, invalid inputs fail closed, failures produce actionable first-divergence reports, and the 1000-step snapshot/reload cases required by `PLAN-v0.2.md` §2.4 are bitwise green. Long soak and future lockstep cases remain explicitly tiered rather than silently omitted.
