# ADR-0007: Versioned snapshot schema and deterministic save/load

- **Status:** Proposed (freezes the v0.2 save/load contract for Wave 1
  W1.2; requires `snapshot.rs`, `SnapshotSection` registry, serde derive on
  `StepConfig`, and the roundtrip/replay tests below)
- **Date:** 2027-01-02
- **Depends on:** ADR-0002 (f64 barycentric state, presentation-only
  `FrameOrigin`), ADR-0003 (Yoshida-4 / cache semantics), ADR-0006
  (contacts, attachments, collision filters — referenced, not re-specified)
- **Inputs read:** `docs/PLAN-v0.2.md` §0, §2.4, §5;
  `crates/stellar-physics/src/{body.rs, world.rs, integrator.rs}`;
  `crates/stellar-engine/src/lib.rs`; `crates/stellar-demo/src/{main.rs, system.rs}`

## Context

`Body`, `PhysicsWorld` (without its `#[serde(skip)]` `AccelCache`),
`BodyId`, `Kind` and `AccelCache` already derive serde, but `StepConfig`
does not, `PhysicsWorld::next_id` is a private field only carried by the
derived impl, there is no envelope/version, no section mechanism for demo
state, and no file I/O. v0.2 needs a deterministic save/load such that a
loaded snapshot reproduces exactly the same future as the original run —
the basis for docking/contact replay tests, soak/repro and F5/F9 quicksave.

Two facts from the current code shape the design:

1. `AccelCache` is derived state: it caches gravity accelerations plus the
   positions/softening they were computed at; `is_valid_for` checks
   bitwise-identical positions. `cached_step_matches_uncached_bitwise`
   proves a warm cache is a pure optimisation (same arithmetic as a cold
   recompute). It is `#[serde(skip)]`, so a loaded world starts cold.
2. `Body::external_accel` is caller input zeroed by the integrator after
   each full step, so at any substep boundary it is zero; a snapshot must
   never capture half-applied thrust.

The engine must not depend on demo types (`PLAN` §5.7), and demo geometry
is regenerated deterministically from seed 42 (`system.rs`), so the
snapshot stores state and content identity, not generated geometry.

## Decision

### 1. Storage format: JSON envelope, `serde_json` with `float_roundtrip`

The on-disk format is a JSON object with a fixed header and a map of named
sections. `serde_json` (workspace `Cargo.toml`) is enabled with the
`float_roundtrip` feature so parsing is correctly rounded and
`parse(format(x)) == x` bitwise for every finite `f64` (including
subnormals and `-0.0`); the serializer already emits shortest round-trip
values via ryu. The test below verifies this rather than assuming it; if a
future codec or serde_json release regresses it, the roundtrip test fails
and the codec is changed, not the guarantee.

Rationale over RON/bincode:

- Self-describing and human-inspectable, which matters for a debugging
  artifact used to reproduce physics bugs and for migration/unknown-section
  handling.
- Tolerant of additive evolution: `#[serde(default)]` on optional physics
  fields and ignoring unknown optional sections both work without a
  compiled schema (bincode does not).
- RON's float formatting/parsing does not carry a comparable
  correctly-rounded guarantee and is an extra dependency for no gain.

Envelope (serialized as `serde_json::Value`-compatible struct, not a
free-form blob):

```json
{
  "format": "stellar-snapshot",
  "version": 1,
  "engine": { "...": "engine-owned payload, see §2" },
  "sections": {
    "demo": { "version": 1, "data": { "...": "demo payload" } }
  }
}
```

- `format`: literal `"stellar-snapshot"`; a mismatched tag is a hard
  error (someone loaded a different file).
- `version`: unsigned integer schema version of the envelope and
  engine payload together; starts at `1` for v0.2. This is the only
  format version; sections carry their own optional `version`.
- `sections`: name → `{ version, data }`. Unknown **names** are ignored
  (a save from a build with a plugin the loader does not have). Unknown
  **required** sections are an error only when the *game* asks for that
  section by name (`Snapshot::require_section::<T>("demo")`); the engine
  itself registers no sections and never knows demo names. A section whose
  `version` is newer than the registered type supports returns a typed
  error.
- No maps keyed by non-ordered data anywhere in the payload. Bodies are a
  `Vec<Body>` in insertion order; `sections` is serialized as a map but its
  contents are only addressed by name, never iterated to produce state.

**Migration policy.** `version` is a monotonically increasing integer, not
semver. On load, `Snapshot::load_into` dispatches on `version`:

- `version == CURRENT`: deserialize directly.
- `version < CURRENT`: run an ordered chain of pure migration functions
  `migrate_vN_to_vN1(Value) -> Value` inside the engine before
  deserializing into the current engine types. Each step is additive and
  covered by a test containing a committed v1 fixture (`tests/fixtures/`)
  that must still load and replay. Physics field evolution is done inside
  `Body`/`PhysicsWorld` via `#[serde(default)]` where truly additive and
  via envelope migration where a value must be transformed; fields are
  never renamed or removed without a migration step (ADR §5.3).
- `version > CURRENT`: return `SnapshotError::UnsupportedVersion {
  found, supported }` — no partial load, no panic, no mutation of the
  live world. (A future build loading an old save is the migration path;
  an old build loading a new save is always a clean refusal.)
- Sections migrate independently: engine migration does not touch
  section payloads; each registered section's loader handles its own
  `version` (a section is an opaque `serde_json::Value` to the engine).

The snapshot is always written as a whole file; migrations run on the
decoded `Value` before any typed deserialization, so a failing migration
never leaves the running world half-updated. `Snapshot::load_into` builds
a complete `PhysicsState`/`World` replacement from the snapshot and swaps
it in only on full success.

### 2. What is serialised (engine-owned payload)

`engine` holds only authoritative simulation state:

| Field | Source | Notes |
|---|---|---|
| `world` | `PhysicsWorld` | `bodies: Vec<Body>` (insertion order, each with `id`, `name`, `kind`, `mass`, `radius`, `position`, `velocity`, `external_accel`), `next_id`, `step_count`, `sim_time_s`. `next_id` must be serialized; it is currently private and derived-deserialized, so add `pub(crate)`/accessor or keep the derive and assert it round-trips (test `ids_stable_across_save`). |
| `step_config` | `StepConfig` | `integrator`, `softening`. Add `#[derive(Serialize, Deserialize)]` in `stellar-physics` — additive derive, no field or default changes (§5.3). |
| `attachments` | ADR-0006 attachment layer | Serialized as physics-owned state (port definitions, `BodyId` references, capture/dwell state). The exact shape is defined in ADR-0006; this ADR only requires that it is inside the engine payload (not a demo section), uses `#[serde(default)]` for additive evolution, and carries dwell timers. |
| `accumulator`, `warp`, `paused` | demo `SimConfig` moved into engine payload or demo section (see §3) | Fixed-step accumulator and time-warp state must restore exactly so the next frame does not change substep count. |

Explicitly **not** serialised:

- `AccelCache` (`#[serde(skip)]`): derived. On load the cache is empty;
  `PhysicsWorld::step` recomputes it in `cache.ensure` on the first step
  from the restored positions and softening. This is exact because the
  cached values are a deterministic function of (bodies in `Vec` order,
  softening) and the cached-step test proves cold vs warm are bitwise
  identical. The replay test (§5) confirms load+step matches an
  uninterrupted run bitwise. A debug/verify hook may compare the first
  post-load acceleration vector against the pre-save cached vector in
  tests; production load does not keep the cache.
- Any `Transform`, render-local f32 coordinate, `FrameOrigin`, camera,
  LOD tier, instanced-rock buffer, light state — presentation. All
  recomputed on load from physics state and the focus policy.
- Interpolation alpha; the render interpolator is reset at load.
- Generated system geometry: the demo regenerates the system from seed 42
  and stores only the seed/spec version and the *state* (bodies, ids,
  attachments). Generated `BodyId`s must match saved IDs — strict
  generation order (same `system.rs` path), asserted by comparing loaded
  ids against the saved world's ids before accepting the save.

Save-boundary invariant: a snapshot may only be taken **between substeps**,
after the accumulator has drained its completed substeps and before the
next call into `PhysicsWorld::step`. At that point `external_accel` is
zero (consumed by the previous step). `snapshot_world` validates this: if
any body has non-zero `external_accel`, or any attachment is mid
TOI-resolution, or the accel cache is mid-step (if reachable), it returns
`SnapshotError::NotAtStepBoundary` rather than writing an ill-defined
state. On load, `external_accel` is forced to `Vec3d::ZERO` after
deserialization (the demo re-derives thrust from `ShipIntent` on the next
frame); this is a no-op for boundary saves and protects against hand-edited
or mid-step files. (The separately named `Snapshot::roundtrip_payload`
test compares raw payload bytes, so the codec roundtrip test still checks
`external_accel` bitwise.)

### 3. Demo sections via `SnapshotSection`

The engine defines a small object-safe trait and registry; the demo
registers implementations at startup. The engine never names demo types.

```rust
pub trait SnapshotSection {
    const NAME: &'static str;          // e.g. "demo"
    const VERSION: u32;                // section schema version
    fn save(&self, world: &mut SnapshotState) -> Result<Value, SnapshotError>;
    fn load(&self, data: &Value, version: u32, state: &mut SnapshotState)
        -> Result<(), SnapshotError>;
}
```

Registry is a `BTreeMap<&'static str, Box<dyn SectionCodec>>` built from
registered types; registration order is fixed and irrelevant to output
because lookup is by name. The engine builds/consumes the envelope; the
demo owns the F5/F9 path and file I/O (PLAN §2.4: engine owns codec/types
only, never paths or permissions).

Demo section (`"demo"`, version 1) contains only state not derivable from
physics:

- `SimConfig`: fixed `substep_dt`, accumulator remainder, warp multiplier,
  paused flag (restored exactly; an accumulator save may only occur at a
  frame boundary after substeps drained — it stores the leftover
  sub-substep accumulator, not an in-flight step).
- `ShipControl` / `ShipIntent`: spawn checkpoint, orientation, control
  mode, and the current intent fields that are *not* derived from keys
  (the input layer is re-read after load, so held keys at load-time are
  applied fresh; the saved intent is only used for paused/automation
  modes).
- HUD state: mode/toggles, last contact message, pause overlay, any
  relative-nav display flags.
- Screenshot/scenario flags that affect what is drawn (`--scenario`,
  HUD visibility), not camera smoothing state.
- RNG: the xorshift64* state word(s) seeded with system seed `42`
  (`system.rs::SEED`) for anything random *after* load (e.g. visual
  debris jitter or future gameplay rolls). System generation itself is
  re-run from seed 42 and must not draw from the saved generator state, so
  the two are separate: `system_seed: 42`, `content_spec_version`, and
  `saved_rng_state: u64` for post-load use. Zero-state is illegal for
  xorshift (`system.rs` guards `seed == 0`); loading a zero state is
  rejected, not silently fixed.

Station/port content IDs and the content spec version/seed are saved so
that a load with a different demo content spec fails loudly
(`ContentSpecMismatch`) instead of silently mismatching body IDs.

### 4. Determinism guarantees

**Definition (in scope):** for the same binary and CPU target, saving
state `S` at a substep boundary, loading it into a fresh world, and
stepping a fixed number `N` of fixed-`dt` substeps produces **bitwise
identical** authoritative state to continuing the original world for `N`
substeps. "Bitwise" means `f64::to_bits()` equality on every `Body` field
(`position`, `velocity`, `external_accel`, `mass`, `radius`), the ordered
`BodyId` list, `next_id`, `step_count`, `sim_time_s`, `StepConfig`, and
attachment state, plus exact equality of demo section state (accumulator,
RNG word). No tolerance is used in the acceptance test.

**Out of scope:** cross-platform/cross-arch bitwise equality (libm/CPU
contraction differences may change rounding; no claim is made and no
platform-dependent transcendentals are added to the hot loop). Render
output is not bitwise-compared, only structurally/visually checked; the
frozen lighting presets and render graph may legitimately differ across
GPU drivers.

**Replay test definition** (headless, `stellar-engine` tests):

1. `snapshot_roundtrip_bitwise`: build a world with several bodies (and
   added/removed ids to exercise `next_id`), attach, save at a substep
   boundary, load into a fresh world, compare every field above with
   `assert_eq!(a.to_bits(), b.to_bits())` (and plain equality for
   non-floats). Runs with the real codec (JSON text, not `Value`), and
   with a `f64` corpus of edge values (`-0.0`, subnormal, `1e308`,
   `1e-308`, values near 1e9 with low bits set) to prove the codec, not
   just typical values.
2. `replay_determinism`: from `S`, clone world A; save to text, load into
   world B; step both 1000 fixed substeps (`dt` = demo substep, fixed
   `StepConfig`) and assert bitwise equality of the full state after.
   Repeat mid-dock, immediately after a contact event, and with attachments
   present. Also run the future state from B against a *fresh* run of the
   same fixed input script (no snapshot) for autopilot/scripted thrust.
3. `ids_stable_across_save` and `version_mismatch_is_error_not_panic`
   (`BadJson`, `UnsupportedVersion`, wrong `format`, missing required
   section, newer required section, unknown optional section ignored).
4. `mid_warp_and_paused_roundtrip`, `origin_is_presentation_only`
   (load with a different `FrameOrigin` focus; physics and 100-step future
   bitwise identical).

**What may legitimately differ after load:** render-only state — camera
pose/smoothing (snapped or preserved per demo UX, not part of physics),
`FrameOrigin` focus (recomputed from presentation policy and the ship
position), LOD tiers, instanced-rock buffers, GPU resource handles, HUD
animation timers, frame/present counters, `PerfStats` windows. The
`AccelCache` is cold on load and warms on the first step; the first step
performs one extra force evaluation (a perf difference only, not a state
difference — proven by `cached_step_matches_uncached_bitwise`).

**Ordering rules that protect determinism** (binding on all new physics
state, especially ADR-0006 contacts/attachments): bodies stay in the
insertion-ordered `Vec`; contact pairs are resolved in a fixed pair order
with deterministic tie-breaking; no `HashMap`/`HashSet` iteration feeds
ordering, sums, or serve as a serialized container; no parallel reduction
in the step/contact loop; RNG state is explicit and captured, never
implicit `thread_rng`.

### 5. F5/F9 quicksave UX

- **F5 quicksave:** serialize the current state to a sibling temporary
  file in the same directory (e.g. `quicksave.json.tmp.<pid>`), `flush` +
  `sync_all`, then `rename` over `quicksave.json` (atomic on POSIX and on
  Windows same-volume renames via the chosen path; if rename-over-existing
  fails on a platform, remove-then-rename only after the temp is fully
  written, and surface failure). A failed/partial write never corrupts the
  previous save. On-screen HUD confirmation (`Saved`) with the path.
- **F9 quickload:** read, validate the envelope, migrate if needed, build
  a complete replacement state, and swap it in only on success (never
  mutate the live world half-way). On success: HUD `Loaded`; reset the
  accumulator/render interpolator to the restored values; re-read input
  fresh; recompute presentation from physics.
- **Corrupt save behaviour:** truncated JSON, wrong `format`, wrong types,
  NaN/Infinity (note: `serde_json` serializes non-finite `f64` as `null`
  and would fail to deserialize — so save-side validation rejects any
  non-finite `f64` in physics state with `SnapshotError::NonFinite` before
  writing, and load-side validation rejects `null`/missing numbers),
  unsupported newer version, or a missing required section all produce a
  typed `SnapshotError` that the demo logs and shows as a HUD `Load
  failed: <reason>` message. **Never panics, never exits, never leaves the
  live simulation mutated.** An old build loading a newer save is
  `UnsupportedVersion`, not a crash. Missing file is a normal error
  message. Unknown sections inside a valid save are ignored with a
  one-line log.
- **Paused/mid-warp:** quicksave is allowed while paused and at any warp
  (the snapshot is taken at the next substep boundary, i.e. between frame
  drains; warp state restores exactly). Quicksave during a mid-TOI contact
  resolution is deferred to the boundary, not captured mid-step.
- **WASM:** v0.2 disables F5/F9 behind a clearly labelled "quicksave
  unavailable on web build" stub (no filesystem; no silent no-op success).
  The codec remains wasm-clean so a browser storage adapter can be added
  later.

## Alternatives considered

1. **bincode / postcard (compact binary):** fastest and smallest, but not
   self-describing: schema changes break old saves outright, no
   unknown-section tolerance, requires a versioned per-type migration
   framework far beyond v0.2 needs, and makes a save opaque to bug
   reporters. Also endianness/varint choices become format contracts.
   Rejected for v0.2; the envelope keeps `format`/`version` so a binary
   codec could be added later behind a different `format` value if file
   size ever matters (it does not for ~250 bodies).
2. **RON:** nicer literals for enums/structs and compact-ish, but its
   float parse/format path does not carry an explicit correctly-rounded
   guarantee for `f64` round-trip, and it adds a dependency for no gain
   over JSON + `float_roundtrip`. Rejected; would have to pass the same
   bitwise corpus test to be reconsidered.
3. **Whole-ECS save (Bevy `DynamicScene` / reflect all components):**
   saves render-side and transient components (`Transform`, meshes,
   handles, systems' built-in timers) that are presentation and must not
   be authoritative; couples the save format to Bevy's reflect/scene
   machinery; makes migration and determinism harder to prove; and leaks
   demo/engine types into the schema. Rejected: save authoritative f64
   physics + explicit typed sections only. `FrameOrigin`, camera, LOD and
   visuals are recomputed.
4. **Store `AccelCache` in the save:** unnecessary (derived, and would
   freeze an internal layout/validation rule into the format); recompute
   is exact and cheap (one O(N²) force evaluation on first load step).
   Rejected.
5. **Save generated system geometry:** duplicates deterministic seed-42
   output, bloats the file, and guarantees divergence when content is
   tuned; saving seed + spec version + physics/attachment state with a
   strict id match check is smaller and fails loudly on content drift.
   Rejected.
6. **Engine-owned file paths/IO:** would put filesystem permissions and
   `std::fs` into the engine and collide with wasm; file I/O stays in the
   demo adapter (PLAN §2.4). Rejected.

## Consequences

**Positive**

- One versioned, human-readable envelope; replay tests can reproduce any
  physics/contact/dock state bitwise on the same binary, making Wave 2–3
  bugs reproducible and future soak/autopilot tests feasible.
- Adding gameplay state is a new typed demo section; the engine and
  physics crates stay game-agnostic and Bevy-free.
- Old saves survive additive physics fields (`serde(default)`) and gain a
  clear migration seam; newer saves are refused cleanly by older builds.
- Atomic write + validate-then-swap means a crash or bad file never
  corrupts the running simulation or the previous save.
- `AccelCache` remains a pure perf detail, never part of the format.

**Negative / costs**

- JSON is larger and slower than bincode (irrelevant at ~250 bodies).
- Correct-rounded JSON parsing depends on the `float_roundtrip` feature
  being kept enabled in the workspace dependency; the roundtrip corpus
  test is the guard (removing the feature or switching codecs must keep
  it green).
- Migration policy adds a per-version module + fixture file per schema
  bump; kept deliberately simple (integer chain, one fixture per version).
- `StepConfig` gains a serde derive and `PhysicsWorld::next_id`/attachment
  state become part of the format contract; future physics fields need a
  migration or `#[serde(default)]` discipline.
- Some state (accumulator, warp, HUD flags, RNG word) must be moved into
  the demo's registered section, slightly refactoring demo resources.
- Non-finite physics values become a hard save error; physics bugs that
  produce NaN will surface at save time (intended) rather than being
  silently persisted as `null`.

**Verification required to accept**

- `cargo test -p stellar-engine`: `snapshot_roundtrip_bitwise` (including
  the f64 edge-value corpus through the real JSON text path),
  `replay_determinism` (1000 steps; mid-dock; post-contact),
  `ids_stable_across_save`, `version_mismatch_is_error_not_panic`,
  `mid_warp_and_paused_roundtrip`, `origin_is_presentation_only`,
  `v1_fixture_still_loads` (committed v1 fixture through the migration
  chain), non-finite/corrupt-file error tests, and atomic-write
  (interrupted write leaves old save intact) test.
- `cargo test -p stellar-physics`: existing integrator/cache tests stay
  green; `StepConfig` serde roundtrip default/values unchanged.
- Demo: F5 save, fly/dock a few seconds, F9 load -> state and screenshot
  match a reference capture; corrupt-file and newer-version hand tests
  show a HUD error and keep the simulation running; "saved while docked,
  loaded docked" scene captured in `docs/verification-v0.2-*.md`.
