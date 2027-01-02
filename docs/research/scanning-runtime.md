# Scanning runtime

- **Status:** Research / specification; no code changes.
- **Source:** `docs/research/scanning.md`, with the snapshot and determinism contracts in `docs/adr/0007-snapshot-schema.md` and `docs/research/determinism.md`.
- **Scope:** deterministic orbital body scanning first, using the same machine for handheld surface features later. `docs/PLAN-v0.4.md` defers full mining/scanning producers to v0.5; v0.4 may consume static `ScanProfile` content for terrain. This document does not claim that scanning is implemented.

## 1. Runtime contract

Scanning is an epistemic layer. It reads physics state but never writes a `Body` or `PhysicsWorld` field.

```text
Content tables + system_seed
        -> ScanCatalog -> ScanProfile (hidden, derived truth)
        -> reveal(profile, stage, sensor/power inputs) -> player readout

PhysicsWorld (read-only, f64 barycentric state)
        -> GateSample (range, cone, LOS, motion, power)
        -> ScanRuntime::advance (once per fixed simulation substep)
        -> ScanRecord / ScanEvent
        -> HUD, quests, economy
```

`ScanProfile` is regenerated from content and seed; it is never serialized. `ScanRecord` is per-save player knowledge and acquisition progress. Quests and economy read records, never hidden profiles. Orbital Detailed scanning is remote inference; handheld Detailed scanning is in-situ measurement and may offer a separate sample action.

## 2. Stage and session state machines

### 2.1 Monotonic record machine

```text
Unknown -> DetectRunning -> Detected
Detected -> SurveyRunning -> Surveyed
Surveyed -> DetailedRunning -> Complete
```

The record stores a **prefix** of completed stages, in `Detect`, `Survey`, `Detailed` order. `Unknown`, `Detected`, and `Surveyed` may each contain partial work for the next stage. A stage cannot be skipped, and completing a stage never regresses the record.

| Record phase | Meaning | Next acquisition |
|---|---|---|
| `Unknown` | No completed stage; optional partial Detect work | Detect |
| `Detected` | Detect complete; optional partial Survey work | Survey |
| `Surveyed` | Survey complete; optional partial Detailed work | Detailed |
| `Complete` | All three stages complete | Optional display refresh only |

### 2.2 Instrument session machine

A session is separate from the record so cancelling or changing targets does not erase knowledge.

| State | Meaning | Transition |
|---|---|---|
| `Idle` | No active session; partial record work may remain | `start`/`resume` -> `Running` |
| `Running` | Current gates pass; fixed-step work is accumulated | Gate failure -> `Blocked`; work complete -> `Idle` plus completion event |
| `Blocked` | Range, cone, LOS, motion, or power gate fails | Gates restored -> `Running`; no work while blocked |

`Paused` is an orthogonal display/input state, not a lost session: game pause stops ticks without clearing the session. On load, restore an active session as paused and require the player to reassert start/hold; do not invent an input edge.

Additional rules:

- Start only the next incomplete stage. Completing a stage clears that stage's progress and emits exactly one completion event; excess work does not carry into the next stage.
- Cancel, target switch, or instrument stow returns the session to `Idle` but retains the record's partial work. The old target can be resumed later. A target cannot be changed underneath a running session.
- There is one active session per instrument. Ship and handheld sessions are independent.
- Re-scanning a completed stage is a `Refresh` session: it may update the display but cannot regress the record, repeat first-discovery credit, or grant another payout.
- If a compatible content-only scan-table version changes, mark old records stale and require re-acquisition before showing new derived values. A system seed/content identity mismatch is instead a typed load error; never silently mix profiles from different content.

## 3. Range, geometry, power, and dwell

### 3.1 Gate sample and rate

All geometry is computed in `f64` from barycentric state before any display cast:

```text
d = length(target.position - scanner.position)
R = stage_range_metric(d, target.radius)       // centre range, or near-limb range for Detailed

if R > gate_range:  Blocked(OUT_OF_RANGE)

range_factor = if R <= reference_range { 1 }
               else { (reference_range / R) ^ falloff_exponent }
power_factor = power_setting / 100             // quantized 1..100 percent

rate = range_factor * power_factor * cone_factor
       * los_factor * motion_factor * atmosphere_factor

work += fixed_dt * rate / dwell_nominal_s
```

`work` is normalized effective dwell, not wall-clock time. `cone_factor` is zero outside the sensor cone; `los_factor` is zero when blocked and otherwise the content atmosphere/terrain attenuation; `motion_factor` is `1 / (1 + (angular_rate / angular_rate_max)^2)` for orbital scans. Ground Detailed additionally requires a stationary platform.

Use **two range values** in each sensor profile: `gate_range` is the hard cutoff and `reference_range` is where nominal dwell is achieved. Require `0 < reference_range <= gate_range`. Setting them equal would make the clamp give every in-gate range the same quality and would defeat the falloff trade-off. Detailed may use `max(d - target.radius, 0)` as its near-limb metric for bodies where a surface pass is meaningful; the choice belongs to the sensor profile, not the HUD.

The falloff exponent is `4` for active radar/lidar and `2` for passive optical/IR stages. Implement those as multiplications (`x*x` and `x*x*x*x`), not runtime `powf`, so the deterministic path does not acquire libm dependence. Reject unsupported or non-finite profile values at content load.

### 3.2 Power and the range/power/dwell trade-off

For a stage with nominal draw `P`:

```text
requested_draw = P * power_factor
if requested_draw > available_allocation:
    Blocked(INSUFFICIENT_POWER)             // no silent degradation
```

At the reference range and full power with no attenuation, nominal dwell completes the stage. Half power halves the rate and therefore doubles the required dwell at the same range. Doubling range reduces the rate by `2^falloff_exponent`: 16x for active sensing and 4x for passive sensing. Maintaining the same rate requires the corresponding power or dwell increase, subject to the power cap; if the cap is reached, move closer or wait longer.

Ship power is an abstract allocation per sensor until a real power system exists. A handheld battery instead drains by `draw * fixed_dt` while active and recharges while stowed. Blocked sessions do not accumulate scan work or stage power drain; idle instrument draw is separate.

Content validation requires strictly decreasing stage gate ranges, strictly increasing nominal dwell and power draw, valid cones/attenuation factors, and finite values. These are load errors, not silent clamps.

## 4. Progress and snapshot persistence

### 4.1 Authoritative progress representation

Do not persist a wall-clock `f32` timer. Use an integer fixed-point work counter so a save/load boundary cannot change the resume value through float formatting:

```text
WORK_ONE = 1u64 << 32
StageProgress { stage: ScanStage, work_q32: u64 }  // 0..=WORK_ONE
coverage_for_hud = work_q32 as f32 / WORK_ONE as f32  // display only
```

The conversion from each fixed-step rate to `work_q32` has one specified rounding rule and is covered by golden vectors. Completion is tested against `WORK_ONE`; the completion step is the integer `world.step_count` of the substep that completed it. Pause, warp, frame rate, and HUD animation never supply progress.

A record conceptually contains:

```text
ScanRecord {
    target: BodyId,
    completed: Vec<CompletedStage>,       // ordered prefix, no gaps
    progress: Option<StageProgress>,      // exactly the next incomplete stage
    first_seen_step: u64,
    content_version: u32,
}

CompletedStage {
    stage: ScanStage,
    completion_step: u64,
    sensor_profile_id: SensorId,
    power_setting: u8,                    // quantized percent
}
```

Keeping sensor and quantized power inputs with each completed stage makes the determinism rule reproducible after load. If future readouts make error bars depend on completion quality as well, persist that quality as another quantized integer; do not reconstruct it from a later slider position or range.

### 4.2 Snapshot section

Use a separate versioned section, `sections.scanning`, with section version `1`:

```text
ScanningSnapshot {
    content: { spec_version: u32, system_seed: u64 },
    records: Vec<ScanRecord>,              // sorted by BodyId
    sessions: Vec<ScanSession>,            // sorted by instrument id
}

ScanSession {
    instrument: InstrumentId,
    target: BodyId,
    stage: ScanStage,
    state: SessionState,
    sensor_profile_id: SensorId,
    power_setting: u8,
}
```

The section contains progress, stage completion metadata, and reveal inputs only. It does **not** contain `ScanProfile`, derived estimate floats, HUD animation, camera state, or a wall-clock timer. Ordered `Vec`s (or ordered maps) are mandatory; hash iteration must not affect bytes or state. Content identity may eventually move to the shared snapshot header, but until then the section must carry and validate it.

Capture occurs only at the common substep boundary after all scan advances for completed substeps. The fixed-step ordering is therefore:

```text
PhysicsWorld::step -> scan advance for that substep -> next substep
snapshot at a boundary between substeps
```

On decode, build a complete staging snapshot and validate it before swapping live state:

- content seed/version matches the running content, or returns `ContentSpecMismatch`;
- target IDs exist and are stable, records are unique and sorted, and completed stages form a valid prefix;
- progress names the next incomplete stage and has `work_q32 <= WORK_ONE`;
- sessions reference valid targets/instruments and do not duplicate an active instrument;
- malformed data, a newer section version, or invalid references return a typed error and leave live scan state untouched.

An old save without the optional scanning section loads with empty scan records. A present but corrupt section is an error, not an empty save. Rebuild the catalog and all player readouts from seed/content and the saved record; never deserialize hidden truth.

The current demo `SaveManager::capture` and `try_load_file` paths only thread `ShipControl` as the `demo` section. A future implementation must thread the scanning section through quicksave, manual slots, autosave/dock autosave, and every load/fallback path. Failed loads must preserve both physics and scan state.

## 5. Determinism and body-seed derivation

### 5.1 Profile derivation

Use stable identity and a domain-separated integer substream:

```text
body_seed  = splitmix64(system_seed, BodyId.0, DOMAIN_BODY)
profile_seed = splitmix64(body_seed, content_spec_version, DOMAIN_SCAN)
profile    = derive_profile(profile_seed, body.kind, content_tables)
```

`BodyId`, not a `Vec` index or a name that can change, is the primary key. A name fallback is permitted only for pre-snapshot saves with an explicit migration rule. Authored bodies override generated draws with explicit table entries. Each body receives an independent substream, so adding or reordering bodies cannot change another body's profile.

Profile draws use fixed order and integer-only bounded mappings. Do not use the system generation RNG's mutable state, `thread_rng`, wall clock, hash-map iteration, `ln`/`exp`, or a random draw at scan completion. The in-memory profile cache is only an optimization and is rebuilt after load.

### 5.2 Readout derivation

The hidden profile depends only on `(content_spec_version, system_seed, target_id)` and content tables. The player readout is a pure function of:

```text
(profile, stage, sensor_profile_id, power_setting)
```

Range, dwell, and completion step determine **when** a stage is revealed, not what the body's truth is. Power may affect declared measurement uncertainty, but never changes the hidden profile. The same inputs produce identical values and error bars on repeated scans, after reload, and in another client with the same content; different scan durations alone do not change the answer.

Survey exposes only coarse estimates and error bars. Orbital Detailed remains labelled `ESTIMATED ±...` when it is remote inference; ground Detailed is labelled `MEASURED` and may produce ground truth. Do not let the HUD turn an orbital inference into an exact measurement. First-discovery/payout consumption is separate authoritative game state and must be persisted by the economy/quest layer if it exists; it is never recomputed from a profile roll.

The integer profile contract is portable by construction. The project's bitwise save/replay guarantee remains scoped to the same binary and CPU target, as in ADR-0007; no cross-architecture bitwise claim is made for floating-point geometry or formatting.

## 6. HUD readouts

A pure `ScanHudModel` is built from the record, catalog, and current gate sample. Formatting is the last step; it never feeds back into scanning.

- **Target bracket and pips:** fill Detect/Survey/Detailed pips as they complete; mark the active stage with text/icon as well as colour. Show `UNKNOWN` for fields not yet gated.
- **Progress ring:** show saved/accumulated coverage, not instantaneous signal. Show `SIGNAL` separately when useful. A ring alone is insufficient: always show a reason line while stalled.
- **Reason priority:** use a fixed priority so tests and players see deterministic text, for example `PAUSED`, `INSUFFICIENT POWER`, `OUT OF RANGE`, `OUT OF CONE`, `BLOCKED BY <body>`, `TARGET TOO FAST`, `STATIONARY REQUIRED`, then `READY`.
- **Power:** show requested draw versus allocation and the quantized setting. A refused scan says why; it does not silently reduce power.
- **Detect:** existence/coarse class, live range/bearing, and unresolved-contact status. Detected contacts enter the contact list.
- **Survey:** mass/radius estimates with deterministic error bars, composition class, atmosphere presence, temperature band, and resource flag. Habitability is only a teaser tier, not a full verdict.
- **Detailed orbital:** full composition/atmosphere/habitability/resource/anomaly breakdown with remote-inference error labels. **Detailed handheld:** measured values and a distinct `Collect sample` action after scanning.
- **Handheld:** reticle/sweep markers are limited to current range and stage; scanning does not reveal out-of-range features. The `Scan` animation is presentation only.

Hide or clear stale readouts on load until the record has been re-derived and validated. Colour is never the only channel; pips, text, and icons carry stage and hazard state.

## 7. Proposed module layout

```text
crates/stellar-engine/src/scanning/
    mod.rs       public exports; no Bevy or demo-content dependency
    types.rs     ScanStage, SensorProfile, ScanProfile, ScanRecord, session types
    runtime.rs   pure state machines, gate evaluation, rate and fixed-step advance

crates/stellar-demo/src/scanning/
    mod.rs       Bevy resource/plugin and fixed-step input/system wiring
    content.rs   table loading, validation, ScanCatalog and authored overrides
    profile.rs   body-seed derivation and pure stage-gated reveal functions
    snapshot.rs  SnapshotSection codec, validation, migration and staging
    hud.rs       pure HUD model/formatters plus thin Bevy readout adapter
```

The engine module owns generic types and deterministic runtime logic. The demo owns content parsing, the concrete system seed/catalog, save integration, and presentation. No scanning module adds fields to `Body` or mutates physics.

## 8. Acceptance tests

Tests are headless wherever possible; HUD tests use pure models rather than requiring a window.

| Area | Required tests |
|---|---|
| Engine state machine | `detect_survey_detailed_cannot_skip`; `block_cancel_target_switch_pause_resume_preserve_work`; `refresh_does_not_regress_or_repay` |
| Engine range/power | `active_double_range_is_sixteenfold`; `passive_double_range_is_fourfold`; `half_power_doubles_dwell`; `insufficient_budget_is_refused`; `reference_range_is_distinct_from_gate`; `surface_range_and_zero_range_are_finite` |
| Engine geometry/time | `cone_los_motion_and_stationary_gates`; `geometry_is_f64_before_display`; `same_substeps_different_frame_partition_match`; `pause_warp_and_completion_step_are_fixed_step` |
| Engine/profile purity | `same_body_seed_same_profile`; `body_substreams_are_independent`; `authored_override_wins`; `reveal_is_stage_gated_and_deterministic`; `scan_does_not_mutate_physics` |
| Demo snapshot | `mid_detect_survey_detailed_roundtrip`; `load_rederives_readout_without_profile`; `save_load_replay_matches_uninterrupted`; `records_and_sessions_have_stable_order`; `corrupt_newer_mismatched_and_missing_target_sections_are_atomic` |
| Demo save integration | `all_save_paths_include_scanning`; `failed_load_preserves_records_and_progress`; `old_save_without_section_loads_empty` |
| Demo HUD | `stage_pips_and_unknown_fields`; `gate_reason_priority`; `orbital_estimate_vs_ground_measured`; `stale_readout_is_cleared_on_load` |
| Content validation | `sensor_ranges_dwell_power_are_valid`; `composition_fractions_and_ids_are_valid`; `content_version_mismatch_is_typed_error` |

Minimum commands after implementation:

```text
cargo test -p stellar-engine scanning
cargo test -p stellar-demo scanning
cargo test -p stellar-engine snapshot
```

Also run the same fixed input script in two processes and compare profile/readout checkpoints. Include save/load in the middle of every stage, repeated save/load cycles, pause and warp, target switching, and both instruments. No tests are run by this documentation-only task.

## 9. Remaining dependencies

Detailed habitability still needs an authored host-star luminosity/flux table; presentation lighting intensity is not a bolometric substitute. A real ship power system, ground features, and multiplayer first-discovery authority remain separate work. These dependencies do not change the pure profile, state-machine, progress, or snapshot contracts above.
