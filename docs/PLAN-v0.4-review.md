# PLAN-v0.4 — Critical Review (deepseek advisor)

- **Reviewed:** `docs/PLAN-v0.4.md`, `PLAN-v0.3.md`, ADR-0010, ADR-0011,
  `docs/research/terrain.md`, plus the repo at `af34da3` (workspace members:
  `stellar-physics`, `stellar-engine`, `stellar-demo`, `stellar-scripting`
  only).
- **Scope:** critique only; no code or plan edits here.

## 0. Verdict

**Needs reordering — not of the headline ranking, but of its foundation.**
The order *combat → EVA → terrain* is right in principle. The plan's baseline
("v0.3 seams landed or landing") is not true at `af34da3`: the combat core,
frame stack, suit physics, save crate, and all networking crates are ADRs or
skeletons, not working seams. Wave 1 of v0.4 also schedules the gameplay core
(self-described as depending on `stellar-physics` + `stellar-save`) before the
`DamageEvent` types it must consume exist, and before `stellar-save` is
extracted.

## 1. Is the ranking right?

| Verdict | Item | Reasoning |
|---|---|---|
| Agree, conditional | 1 Combat | Right #1: largest unmet requirement, forces the event bus and content validator. But only if the v0.3 combat core (`stellar-physics::combat`, `CombatState`, `apply_hull_edit`, `Kind::Projectile`, phaser/torpedo core) is actually merged. It is not; rank 1 silently includes finishing v0.3's largest feature. |
| Agree | 2 EVA before 3 Terrain | `terrain.md` §0/§9 itself says space first, surfaces later, and terrain requires walking. But EVA is not "content only": it includes ADR-0011 Wave A–C (suit actor, micro-substep, `SurfaceProbe`, tether, walking) and the frame stack. As scoped it may be larger than combat. |
| Disagree | 4 Quests before 5 Economy | Circular dependency. The plan's quest slice includes a *deliver* objective in Wave 3, but cargo/economy lands in Wave 4, and the plan itself says quest objectives need "combat + cargo events". Fix by restricting the v0.4 slice to dock + combat objectives or by landing the small cargo-hold seam before quests. |
| Agree | 6 Launcher | Isolated, parallel, safe as stated. |

Minimal reorder:

1. **Pre-flight dependency gate** (v0.3 exit gates: combat core, server,
   `CombatPlugin`, `stellar-save`; ADR-0011 Wave A–C) or pull the missing
   seams into v0.4 Wave 1 as explicit tasks.
2. Combat shipped (content + `DamageEvent` + validator).
3. EVA shipped.
4. Terrain (one Veyra patch, biome/scan agreement).
5. Quests — dock + combat objectives only, no deliver.
6. Economy + haulers (after an ADR-0010 amendment for cargo mass), then the
   deliver objective.
7. Launcher in parallel throughout.

## 2. Are the seams real?

| Claimed seam | Actual status at `af34da3` | Gap vs plan |
|---|---|---|
| `CombatState`, `apply_hull_edit`, `DamageEvent`, `Kind::Projectile` | ADR-0010 only; no `combat.rs`; `Kind` has 8 variants (`body.rs`) with no `Agent`/`Projectile` | Rank 1 and Wave 1 gameplay core cannot compile against it. |
| `Attachment` / docking | Real (`attachment.rs`, `world.attachments`, ports, capture dwell, pinned children) | Correctly **not** used for modules (ADR-0010 §1.2 rejects it for good reasons). The plan should say module state is `CombatState`, not attachments, or readers will assume otherwise. |
| `FrameId` / `ActiveFrame` / `SurfaceProbe` | Skeleton only: `render/frames.rs` uses `Surface { anchor: Vec3d }`, no `SurfaceAnchor`, no attitude read, infallible resolve, different names from ADR-0011 | Plan treats "frame stack" as landed. Contract drift must be closed (ADR-0011 Wave A) before EVA. |
| Shared attitude table | Real (`attitude.rs`, `PhysicsWorld.attitudes`) | Good — this seam is genuinely landed and matches ADR-0011. Keep combat `ShipRecord::frame` an adapter only. |
| Save envelope | `stellar-engine/src/snapshot.rs` (`CURRENT_VERSION = 1`, `SnapshotSection`, `migrate_value`), inside the Bevy-dependent engine crate; no `stellar-save` crate | `stellar-gameplay` depending on `stellar-save` requires the unlanded v0.3 W2.2 extraction. Plan does not list it. |
| Scripting hooks | Record-only Rhai bindings (`bindings.rs`), no damage/quest events; `ScriptState` already owns `quests: BTreeMap<String, String>` and its own xorshift `rng_word` | Direct collision with "single-writer managers" and "counter-keyed PRNG stored in `GameState`". Two quest owners and two RNG streams. |
| Networking | No `stellar-net`, `stellar-server`, or `stellar-client` crates; no `stellar-gameplay` | "Gameplay core runs on the server from day one" has no server and no wire schema for combat state. |
| Cargo holds as modules | ADR-0010 computes `Body.mass = core_mass + Σ dry_mass`; no field for cargo contents mass | "cargo holds as modules (mass-aware via `apply_hull_edit`)" is not implementable without an ADR-0010 amendment (mutable module mass or a cargo ledger). |
| Terrain replaces only the probe backend | `terrain.md` needs `surface_radius(body, direction)` (gnomonic patch + grid); ADR-0011 `frame_pose(Surface)` uses anchor-only scalar `surface_radius`, and §1.5 says anchors are not serialized while `terrain.md` §7 saves `patch_anchor` | Not just a probe swap: `frame_pose`, anchor semantics, and save policy all need an ADR-0011 amendment. |

**Event bus wording must be sharpened.** ADR-0010 §5 says combat events are
*returned from the substep call, not stored*; ADR-0013 scripting stages
deferred commands drained at a boundary. A "single typed event bus" must be a
plain `Vec<GameEvent>` produced per substep and drained in fixed order — not a
Bevy `Event`/`Resource` queue spanning frames. As written, it implies a second
event path beside `ContactEvent`/`WeaponHit`/`DamageEvent` returns, risking
ordering and snapshot nondeterminism. Because `stellar-gameplay` is
Bevy/Rhai-free and `stellar-scripting` is Bevy-coupled, an adapter layer is
also required; the plan never names it.

## 3. What is missing

### 3.1 Save migration

The plan says only "saves store ids, seeds and manager state". Missing:

- A version bump/migration policy for v0.2/v0.3 saves once `CombatState` and
  gameplay sections join the envelope; committed fixtures per migration.
- Reconciliation of the existing `"demo"` section, which stores `ShipControl`'s
  f32 orientation and `spawn_position/velocity`, with the shared attitude table
  and ships-as-`ShipRecord` (no ghost ships on load; salvage/fit rules for old
  saves).
- `content_spec_version` **and** snapshot version as two distinct axes: state
  what invalidates a save vs what only rejects content.
- Terrain: `terrain.md` §7 stores `(body_id, terrain_spec_version,
  patch_anchor)` and treats checksum mismatch as a loud error — but a visual
  tweak must not brick an in-progress save. Define tolerance/regeneration
  policy explicitly.
- Quest state has two candidate owners (new `"quests"` section vs
  `ScriptState.quests` in the scripting section). Migration must pick one;
  active dialogue sessions must close `interrupted` on load (plan notes this,
  but not the section merge).

### 3.2 Networking sync of combat state

- No wire schema or quantization rule for `CombatState`: per-module HP/online
  relationships, shield charges/`last_hit_s`, cooldowns, projectiles, wreck
  churn. The v0.3 budget spike covered 254 bodies, not ships × 20 modules +
  32 torpedoes + 8 markets.
- Missing split between snapshot state and reliable one-shot events
  (`DamageEvent`, module loss, wreck), delta encoding, and culling for module
  records.
- Missing fire authority: the server must validate phaser/torpedo commands at
  a substep boundary (ray query and damage resolution server-side); without
  prediction/reconciliation (deferred to v0.5) hit registration will be
  server-RTT late. Acceptable, but state it as a known v0.4 limitation.
- `content_digest` currently covers physics/config; it must also cover module
  specs, terrain profiles, and quest/economy content or clients will disagree
  silently.
- Server-side persistence of gameplay sections is unaddressed.

### 3.3 Performance of per-module bodies (and the real costs)

The plan correctly avoids per-module `Body`s (ADR-0010 §1.2), so there is no
O(N²) contact growth with modules. The costs it does not budget:

- `apply_hull_edit` clears `AccelCache`. One module loss forces a full O(N²)
  gravity recompute on the next step. A salvo destroying several modules on
  one ship in one substep clears the cache once per module, not once. Batch
  edits per ship per substep (dirty set, single clear after the damage pass).
- Wreck replace (`remove` + `add`) changes body count, another cache miss per
  destruction; many wreck events in a battle are a repeated full-force cost.
- Phaser rays enumerate bodies and module spheres per shot: O(shots × modules)
  per substep. Cap shots per substep and index modules by ship; add a bench
  line for it (plan has none).
- Body count grows (8 haulers, suits, ≤32 torpedoes): N up ~15%, contact cost
  up ~30%; include in Scene D instead of assuming noise.
- Terrain: 16.8 MB CPU grid per patch, ~10 MB mesh cache, 150–220k tris,
  100–150 draw calls, ~1 s synchronous bake on first descent, worst-case LOD
  rebuild 1.6 ms vs a 1.5 ms Medium render-CPU budget. Adopt `terrain.md` §8
  cost controls as pre-agreed fallbacks and measure bake on wasm/WebGL2.

### 3.4 Other gaps worth fixing in the sketch

- Wave 1 ordering: gameplay core + event bus + validator is scheduled before
  the combat physics it consumes and before `stellar-save` exists. Either land
  a minimal physics-owned `DamageEvent`/`CombatState` in the same wave or
  invert the order.
- Content validator ownership and caps: no schema/tooling owner, no pack-size
  limit, no statement that `content_spec_version` bumps `content_digest`.
- Verification: add explicit acceptance checks for save migration, combat
  state replication, and terrain bake/checksum determinism; the plan's
  headlines cover replay, EVA continuity, and renders only.

## 4. Top 3 risks and mitigations

1. **Phantom seams / schedule overrun (highest).** v0.4 ranks features as
   consuming seams that exist only as ADRs/skeletons; waves 1–3 can start but
   not pass exit gates.
   *Mitigation:* a real pre-flight gate (not a docs pass) that merges or
   re-baselines the v0.3 exit gates; freeze `DamageEvent`, `CombatState`,
   `FrameId`/`ActiveFrame`/`SurfaceProbe`, and the save section API in an ADR
   addendum before Wave 1; require repo-level evidence per wave exit.
2. **Combat state networking and authority are unmodeled.** Snapshot budget,
   reliable damage events, server fire validation, and content digest will be
   discovered mid-implementation.
   *Mitigation:* pair the Wave 1 gameplay core with a protocol/quantization
   spike using worst-case content (4 ships × 24 modules, 32 torpedoes, 8
   markets) against the 1150 B datagram; define the replicated subset, the
   reliable event channel, and server-validated fire commands up front; state
   the no-prediction limitation in the plan.
3. **Determinism and state-ownership blowout.** `GameState`, `PhysicsWorld`
   (`CombatState`/`attitudes`/`suits`), and `ScriptState` all claim quests,
   RNG, and cargo/mass; saves and replay will expose the double owners.
   *Mitigation:* write one field-ownership table in pre-flight; make
   `ScriptState` read-only for quests/RNG (deprecate its fields or move them
   into `GameState`); keep one counter-keyed PRNG; amend ADR-0010 for cargo
   mass; batch hull edits; add save-version fixtures and replay tests per new
   section.

## 5. One thing to cut

**Cut the full economy and the 8 haulers from v0.4 (defer to v0.5).** Keep at
most a wallet/cargo readout for the demo HUD. It is last by leverage, has a
circular dependency with quests, requires an ADR-0010 amendment for cargo
mass that the plan does not schedule, and adds 8 bodies plus market state to
an unmodeled network/replay surface. Freeing that wave buys the pre-flight
seam work and save migration the plan currently omits.
