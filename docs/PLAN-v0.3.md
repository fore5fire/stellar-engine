# Stellar Engine — v0.3 Milestone Plan

- **Status:** Proposed (planning deliverable; no code changes in this document)
- **Date:** 2027-01-06
- **Baseline:** v0.2 Waves 1–2 landed — contact physics, attachments/docking
  math, `ShipIntent`, deterministic save/load (ADR-0007 envelope),
  `PerfStats` + measurement baseline. Assumes v0.2 Waves 3–4 (station content,
  LOD, approach assist) land in parallel and are already stable before v0.3
  integration waves; v0.2 §5 frozen contracts remain in force.
- **Inputs read:** `requirements.md`, `docs/PLAN-v0.2.md`,
  `docs/architecture.md`, `docs/adr/0001`–`0011` (notably ADR-0009
  networking, ADR-0010 ship modules, ADR-0011 EVA/nested frames),
  `docs/research/networking.md`, `atmosphere.md`, `relativistic.md`,
  `gpu-forces.md`, `ship-modules.md`, `eva.md`, `quests.md`, `economy.md`.
- **Optimisation order:** (1) what unblocks the most requirements,
  (2) that the authoritative state/seams stay one f64 kernel,
  (3) what the player feels first, (4) physics accuracy at extremes,
  (5) GPU use only where measured, (6) the demo remains flyable,
  headless-testable and screenshot-verifiable after every wave.

> **Research/docs gaps noticed while planning** (fix in a separate docs pass,
> not in this file's scope):
> - `docs/research/terrain.md` and `docs/research/animation.md` **do not
>   exist**. Anything depending on mesh terrain, rigged/animated characters or
>   lip sync is therefore deferred on knowledge grounds, not just priority.
> - `docs/adr/0010-ship-modules.md` says `ship-modules.md` did not exist when
>   written; it now does. The research brief's module model agrees with
>   ADR-0010, but the brief names `ShipState`; ADR-0010 names `CombatState` +
>   `ShipRecord`. Use ADR-0010's names; reconcile prose in a docs pass.
> - `docs/adr/0011-eva-nested-frames.md` says `eva.md` did not exist; it now
>   does. They disagree on one load-bearing point: `eva.md` §0 puts the suit
>   through the ordinary n-body Yoshida step, while ADR-0011 puts the suit
>   outside it as a local actor with a ≤1/60 s micro-substep. Per ADR-0011's
>   own note, **ADR-0011 wins**; record the reconciliation in the ADR.
> - ADR-0010 keeps attitude in `ShipState::frame`; ADR-0011 adds
>   `PhysicsWorld.attitudes: BTreeMap<BodyId, BodyAttitude>`. v0.3 must have
>   **one** attitude table (see §0), not two.
> - `relativistic.md` proposes a "`StepConfig` flag" for 1PN while
>   PLAN-v0.2 §5.3 freezes `StepConfig` fields and requires new config types.
>   v0.3 uses a new `PnConfig` + additive stepping entry point, not a new
>   required `StepConfig` field.
> - `docs/PLAN-v0.2.md` notes the same pre-existing drift in `PLAN.md`,
>   `docs/assets.md` and `docs/demo-system.md`; unresolved as of this plan.

---

## 0. The one architectural decision v0.3 must get right first

**Make authoritative gameplay state world-owned, side-tabled, and
Bevy/transport-free: one f64 kernel + one shared attitude/frame seam + one
Bevy-free save/replication path for demo, server and client.**

Concretely:

- **All new authoritative state lives in additive `#[serde(default)]` side
  tables on `PhysicsWorld`** (`attitudes`, `combat`, `suits`, `tethers`),
  owned by `stellar-physics`, not in demo globals, Bevy components, render
  `Transform`s, or wire-only structs. `Body`'s frozen struct/serde shape is
  untouched; `BodyId`-keyed `BTreeMap`s give deterministic order.
- **One attitude contract.** A single `BodyAttitude { orientation: DQuat,
  angular_velocity: Vec3d }` table is read by dock-port math, combat module
  world positions/shield facings, suit/surface velocity (`ω × r`), and frame
  resolution (`frame_pose`). ADR-0010's `ShipRecord::frame` and the demo's
  f32 `ShipControl::orientation` become intent/presentation adapters that
  write/read this table — never a second source of truth.
- **One Bevy-free save envelope.** Extract the ADR-0007 snapshot
  envelope/section registry out of `stellar-engine` into a headless
  `stellar-save` crate (re-exported at `stellar_engine::snapshot` so v0.2
  callers keep compiling) so `stellar-server`, which must not depend on
  Bevy, writes and reads the *same* f64 snapshot format as the demo. No
  server-side save fork.
- **One intent / one authority gate.** `ShipIntent` (from v0.2) is the only
  gameplay input, written by keyboard, gamepad, autopilot, or network. A
  `NetMode` gate makes it structurally impossible for a network client to
  step the authoritative `PhysicsWorld`; wire snapshots (quantized,
  datagram-sized, render-only) and save snapshots (unquantized f64) are
  distinct types sharing one replication registry.
- **One mutation path for mass/radius and local actors.** `apply_hull_edit`
  in physics clears `AccelCache` on any module-loss mass/radius edit; the
  suit micro-substep, attachment pinning and contact resolution are all
  physics-owned modules, not gameplay scripts.

If v0.3 gets this wrong — modules as child bodies, attitude only in the
demo's f32 `Transform`, the server copying the save format, clients
simulating their own n-body world, or EVA teleporting between local frames —
then multiplayer combat, quests/economy hooks, terrain, vehicles and
cross-platform saves all require another rewrite. Everything below is
sequenced so the shared state seams (Wave 1) land before any feature
depends on them.

---

## 1. Feature ranking (top 5 for v0.3)

| Rank | Feature | Why this rank | Unblocks |
|---|---|---|---|
| 1 | **Dedicated-server networking, first cut** (ADR-0009: snapshot-budget spike → `stellar-net` protocol/quantization → `stellar-server` authoritative QUIC host → client link + interpolation-only sync, native QUIC + wasm WebTransport) | The largest unmet requirement checkbox, an ADR is already decision-grade, and it forces the single-owner state/save/replication seams above. Co-op is a top-level requirement ("Online support (co-op)") and `content_digest`/authoritative server shape must be fixed before gameplay grows. | Co-op quests/combat, server-side economy, shared stations, future prediction phase 2 |
| 2 | **Ship modules, weapons, shields and destruction** (ADR-0010 first slice: hull `Body` + `CombatState`, f64 attitude, 4-facing shields, phaser rays, torpedo bodies, module hit/HP, `apply_hull_edit`, single AI frigate) | Second big requirement ("Ship combat (shields, phasers, torpedoes, destructible ships)"); reuses v0.2 contact solver and snapshot envelope; requires the shared attitude seam and a mass-change helper whose cache-invalidation trap is cheap to fix now and expensive after content exists. | Hailing/hostile quest endings, mining/salvage hooks, structure destruction, NPC AI |
| 3 | **EVA frame stack + suit** (ADR-0011: `FrameId`/`ActiveFrame`/`FramePose` over `FrameOrigin`, `Kind::Agent` suit micro-substep, sphere-surface walking, tether, first-person camera) | Requirement "Seamless EVA" + "First person walking around ship, station, world"; also delivers the frame/attitude seams that atmosphere interiors, terrain and vehicles will need. Depends on the same attitude table as combat, so pairing them early avoids two attitude paths. Ranked below combat because the suit is vacuum/sphere-baseline only in v0.3. | Surface views, landing (later), station interiors, terrain |
| 4 | **1PN relativistic gravity + relativistic diagnostics** (diagnostics first; flag-gated `PnConfig` kick at each Yoshida stage, default off; relativistic ship thrust kinematics later in the same feature) | Requirement "Full, unrestricted relativistic kinematics. no speed limits" and accuracy at extremes are user priorities; `relativistic.md` §4.1 shows it is cheap, independently shippable and **bitwise identity when off**. It is not on the critical path for player-facing content, hence rank 4, but it must land before any "relativistic" claim or high-β content. | High-β validation, future PN physics, honest diagnostics |
| 5 | **Planet atmosphere shells** (exterior Bruneton-style LUT Rayleigh/Mie shell, CPU-baked LUTs; rim-glow fallback on Low; High live ray-march opt-in only) | Requirement "high fidelity lighting" and the most visible planet-fidelity jump; independent of physics/network, and `atmosphere.md` already specifies Medium ≤16.6 ms and WebGL2 constraints plus a cheap fallback. Ranked last of the five because it is presentation-only and must not jeopardize the perf gate of the four above. | Surface-frame sky (v0.4), cloud/terrain atmosphere later |

### Explicit deferrals (v0.3 will not do)

| Candidate | Decision | Reason / trigger to revisit |
|---|---|---|
| **GPU force kernel prototype** | **Deferred unless the measured trigger fires** | `gpu-forces.md` §0/§5: CPU f64 remains authoritative; only prototype if `PerfStats` shows sustained force-loop > 25% of frame budget at a requested warp, > 2×10⁸ pair-evals/s, or N ≥ 5000. If it fires, it is a native-Vulkan/wgpu df64 direct prototype behind `ForceBackend`/`StepConfig`-adjacent config, never plain f32 and never WebGL2. v0.2's `PerfStats` measurement is the gate; no prototype is scheduled in v0.3 waves. |
| **Quests, dialogue trees, factions, hailing** | Deferred to v0.4 | `quests.md` §11 sequences the core after docking as a vertical slice, and its combat objectives need ADR-0010's `kill/damage/protect` events. The pure engine core + `"quests"` snapshot section is cheap but content-dependent; land after combat + co-op authority exist. Trigger: v0.3 combat/`DamageEvent` bus stable. |
| **Economy (trade, money, cargo)** | Deferred to v0.4 | `economy.md` §12 v0.3 scope assumes finished hauler docking and cargo holds; `ship-modules.md` cargo modules and quests/factions interact with it. Deferring keeps v0.3 focused on the three big requirement checkboxes. Trigger: docking content + hauler flight + cargo modules stable. |
| **Animation (rigged models, blending, lip sync)** | Deferred to v0.4 | No `docs/research/animation.md` exists yet; no rigged assets are cleared (`docs/assets.md` licensing unresolved). Nothing in v0.3 needs it. |
| **Terrain (mesh/heightfield collision, real relief)** | Deferred to v0.4 | No `docs/research/terrain.md` exists; ADR-0011 explicitly ships `SurfaceProbe` sphere baseline and defers mesh terrain. `collider-shapes.md` shows mesh is its own multi-wave project. |
| **Station interiors, vehicles, multiple suits/NPCs, hand-to-hand combat** | Deferred to v0.4+ | Per ADR-0011 §4: needs mesh/interior colliders, interior frames, agent-vs-agent contacts and networking authority. |
| **Ship prediction/reconciliation, interest management beyond the spike's fallback (a)** | Out of v0.3 | ADR-0009 D4: interpolation-only in v0.3; prediction is phase-2 and only if soak tests show thrust/interpolation error is felt. Interest fallback (a) distance cull is applied only if the Wave 1 budget spike requires it. |
| **Mining / scanning systems** | Deferred to v0.4 | Research briefs exist (`mining.md`, `scanning.md`) but they are content/economy producers; economy is deferred. |
| **Lighting technique changes beyond atmosphere shells** (point lights, raytracing, auto-exposure) | Out of scope | Consume the frozen preset ladder; atmosphere is added within the existing `resolve_preset` rules with a Low fallback. |
| **Save schema cross-platform bitwise guarantee** | Never claimed | Same-binary/arch determinism only (ADR-0007). Wire snapshot is not a save. |

---

## 2. Feature specifications

Each feature names the **existing seam it extends**, its **acceptance
criteria** (headless tests + screenshot checks), and its **physics/precision
traps**.

### 2.1 Dedicated-server networking (ADR-0009)

**Seam**

- New headless crates: `stellar-net` (protocol messages, postcard codec +
  stream framing, `quant` focus-relative fixed point, `content_digest`,
  replication registry, wire snapshot vs save types), `stellar-server`
  (session manager, per-session fixed-step `PhysicsWorld` thread, QUIC
  endpoint, server-owned ADR-0007 saves), `stellar-client` (background tokio
  QUIC/WebTransport link bridged via channels; nothing blocks the Bevy loop).
- `stellar-physics` gains only an additive state-hash helper (headless, no
  transport dependency). `stellar-save` (extracted in Wave 1) is the shared
  save envelope.
- Engine `net/` (`input`, `replication`, `NetMode` gate) plugs into existing
  `ShipIntent` (v0.2 W2.3), `PhysicsState`, `SnapshotSection` registry and
  `FrameOrigin` presentation path. Demo adds lobby/join and `--net` flags.
- Transport: `quinn` native + `wtransport` browser sharing one session
  manager/wire protocol; ALPN `stellar/<PROTOCOL_VERSION>`, self-signed dev
  certs, `MAX_FRAME_LEN` 1 MiB, datagrams never fragmented.

**Acceptance**

- Headless `stellar-net`: codec round-trip, partial-stream decoder tolerant
  of split reads, datagram tag dispatch, `MAX_FRAME_LEN` rejection,
  `content_digest` mismatch refused with `Fatal`, protocol-version mismatch
  refused at ALPN; **snapshot budget test**: pessimistic 254-body quantized
  snapshot fits one datagram (~1150 B pre-MTUD), and the test records whether
  fallback (a) is required.
- Headless `stellar-server`: input loss/duplicate/reorder (`last_seq`,
  latest-wins levels, edge counters fire once, `applied_seq` stamped at
  integration), unowned-slot rejection, malicious/malformed/oversized frame
  rejection, 254-body session steps fixed `h` for 10k ticks with no
  wall-clock drift, save/reload mid-session through ADR-0007 envelope
  bitwise, `NetMode::Client` cannot step the authoritative world.
- Engine `net`: snapshot buffer drops stale/out-of-order frames, interpolation
  clock slews ±5% and snaps past the threshold, no panic on empty/stale
  buffer; reliable dock/undock event handling; `state_hash` diagnostic logs.
- Demo: native QUIC two-client smoke (host session, second client joins,
  both see the same ship/world interpolation) and wasm WebTransport smoke
  (browser joins, receives snapshots, cannot step sim). Screenshots of the
  multiplayer scene show both clients' ships rendered from server state.
- Perf: server public tick cost measured; network work never appears in the
  client's physics/UI frame budgets; interpolation present under 2% packet
  loss in a loss-injection test.

**Physics/precision traps**

- Everything keyed to `server_step`, never wall clock; `sim_time_s` is
  diagnostic. Warp is a server policy, not a client claim.
- Authoritative state stays unquantized f64; quantize only at the wire codec
  boundary. Never deserialize a wire snapshot back into `PhysicsWorld`.
- `content_digest` must cover `StepConfig`, Yoshida weights, system
  spec/seed, content spec version and contact/attachment/combat config; any
  physics change bumps it and `PROTOCOL_VERSION`/ALPN intentionally.
- Saves at substep boundaries only; server owns saves; client saves are
  separate local files and never overwrite a server session save.
- `stellar-server` must not pull in Bevy; `stellar-physics` must not pull in
  `quinn`/tokio (CI `cargo tree` checks).

### 2.2 Ship modules, weapons, shields and destruction (ADR-0010)

**Seam**

- `stellar-physics::combat` (new): `ModuleId`, `ModuleKind`, `Facing`,
  `ModuleRecord`, `ShipRecord`, `CombatState`, `ShieldBank`, `DamageEvent`,
  `BeamShot`, `Projectile`/torpedo state, pure f64 guidance/lead helpers.
  `CombatState` is a `#[serde(default)]` field on `PhysicsWorld`.
- Attitude from the shared `PhysicsWorld.attitudes` table (Wave 1) — no
  second `ShipRecord::frame` store; `apply_hull_edit(world, hull, ...)` is the
  only mutation helper for mass/radius changes and always invalidates
  `AccelCache`.
- Contact layer: add `Kind::Projectile` (torpedo) and
  `ContactOutcome::WeaponHit` (torpedo never merges/impulses; combat layer
  detonates and removes it); `CollisionFilter` gains
  `torpedo_vs_ship`/`torpedo_vs_body`/`torpedo_vs_torpedo` (default true,
  true, false). Phasers are deterministic swept rays, no bodies.
- Engine `CombatPlugin` (new) mirrors `DockPlugin`: module/shield/beam/
  torpedo visuals + HUD-facing state reading `PhysicsState` only; no
  physics writes. Ship class specs live in demo content.

**Acceptance**

- Headless physics:
  - `combat_snapshot_roundtrip_bitwise` + `replay_determinism` with beams in
    flight, torpedoes live and a pending module-loss cascade.
  - `hull_mass_ledger`: `Body.mass == core + Σ surviving modules`, radius
    volume-derived; `apply_hull_edit` clears `AccelCache` (a step after
    module loss equals a cold-cache reference bitwise).
  - `phaser_hit_attributes_to_module`: known line hits the engine sphere,
    not the hull; HP drops only there; friendly fire / out-of-range rejected.
  - `shield_absorbs_then_hull_takes_remainder`; `shield_generator_destroyed_stops_recharge`.
  - `engine_destroyed_zeroes_thrust`; `hull_destruction_conserves_mass`
    (wreck mass equals surviving ledger); `torpedo_detonates_not_merges_on_planet`
    (planet mass unchanged, `WeaponHit` emitted, no impulse).
  - `torpedo_pn_intercepts_manoeuvring_target`; `beam_lead_hit_at_range`
    with/without lead; `ai_selects_exposed_module`.
  - `attitude_shared_single_source`: port math, module world positions and
    suit/surface velocity all read the same `attitudes` entry.
- Perf: combat layer adds no bodies except live torpedoes (cap ≤ 32);
  module-hit queries are O(modules) per shot/contact, not O(N²) contacts.
- Screenshot: demo scenario with player ship + one AI frigate: phaser beam
  visible, shield facing flashes/absorbs, module separation/destroyed hull
  visible as inert wreck/debris; HUD shows modules, shield facing state and
  target status; vision-verified.

**Physics/precision traps**

- Never edit `Body.mass`/`radius` directly; only `apply_hull_edit` (§ADR-0010
  §3.1). Stale `AccelCache` silently diverges replay.
- Modules are not bodies; no attachments/ports per module; no O(N²) module
  colliders. Hull origin is `Body.position`; `com_local` tracked separately,
  never used to teleport position.
- Deterministic ordering: module iteration is `BTreeMap` order; no random
  hit rolls (counter-keyed PRNG only if ever needed).
- No drag, no speed cap; torpedo mass must be finite > 0; removal through
  `world.remove` keeps `BodyId` bookkeeping stable.
- No ghost `ShipRecord` without matching hull `BodyId`; destruction removes/
  replaces through physics helpers, not render deletion.

### 2.3 EVA frame stack and suit (ADR-0011)

**Seam**

- Engine `frame` module (Wave 1): `FrameId` (`System | Body(BodyId) |
  Surface{body, anchor}`), `SurfaceAnchor`, `FramePose`, `ActiveFrame`,
  `frame_pose(world, frame)`, `to_frame`/`from_frame`. `FrameOrigin` stays
  exactly the frozen translation-only projection of the active frame;
  `ActiveFrame` carries rotation and selection policy with hysteresis.
- Physics: additive `Kind::Agent` (suit), `suits`/`tethers` side tables (or
  `SuitState`), new `suit` module with a fixed ≤1/60 s micro-substep
  (gravity sampled from the macro n-body positions held fixed for the
  substep window, test-particle), `SurfaceProbe` sphere backend over
  `Body.radius`, grounded spherical walk controller, one-sided tether
  inequality. `FrameId::Surface` uses the same `surface_radius` lookup as
  the probe/collider.
- Demo: `EvaIntent`/`SuitIntent` derived from existing input; first-person
  camera in the active frame; entry/boarding via existing capture gates
  (no teleport); warp locked to 1 while EVA is active; HUD prompt.

**Acceptance**

- Headless physics/engine:
  - `frame_origin_projection_preserved`: existing v0.2 `FrameOrigin` tests
    pass unchanged; `ActiveFrame` translation equals `FrameOrigin` focus.
  - `frame_rebase_continuity`: rebase + mode switch leaves camera and all
    transforms continuous to < 1e-3 m; no visual jump.
  - `suit_inherits_ship_velocity` (bitwise ship velocity + separation
    offset); `suit_substep_contact_no_tunnel` at 5 m/s, 1/120 s substep, 0.5 m
    surface; `walking_stays_on_sphere` (|x − x_body| = R + r to < 1e-6 m over
    10k substeps including a great-circle loop); `tether_never_exceeds_length`
    (random thrust, slack produces no force); `boarding_capture_no_teleport`;
    `rotating_surface_velocity` (`ω × r` uses shared attitude).
  - `eva_snapshot_roundtrip_bitwise` + replay with suit/tether state.
- Screenshot: `--scenario eva` (ship in background, suit in first-person/
  close view near hull), `--scenario surface-walk` (Veyra low-g limb, suit
  standing/walking on sphere with correct up direction), tether visible and
  taut/slack state; vision-verified, no origin pop.

**Physics/precision traps**

- Never integrate the suit in a body/surface-local frame or convert back;
  authoritative state is barycentric f64. Local frames are derived views.
- Do not lower the global n-body substep 60×; suit has its own multi-rate
  step and does not feed back into celestial bodies. Warp locks to 1 during
  EVA.
- Terrain is the `SurfaceProbe` seam: sphere now, mesh later; never fake
  relief with per-vertex hacks or a second radius source.
- Rotating gravity is a contact phenomenon (relative velocity against moving
  surface), not a new term in `compute_accelerations`; artificial gravity is
  suit/body-frame only, never in `force.rs`.
- Capture uses distance/speed/alignment gates + dwell + stored residual; no
  teleport, no snap beyond gate bounds. Origin recentre must rebase camera in
  the same frame before transform sync.
- No speed cap for free-fly EVA thrust; walk servo speed bound only.

### 2.4 1PN relativistic gravity and diagnostics (ADR-0003 extension)

**Seam**

- `stellar-physics::pn` (new): `compute_pn_accelerations(bodies, eps)`
  (O(N²), uncached, velocity-dependent, harmonic gauge per `relativistic.md`
  §1.2), applied as an explicit kick at each of the four Yoshida kick sites
  immediately after the Newtonian kick, scaled by the same `fraction * dt`.
- Additive stepping entry (`step_yoshida4_pn` or a `ForceConfig`/`PnConfig`
  parameter — **not** a new required `StepConfig` field, preserving
  PLAN-v0.2 §5.3) with `enabled: false` default. Existing `world.step` stays
  bitwise identical when off; `AccelCache` is untouched and PN is never
  folded into `compute_accelerations`.
- Diagnostics helper: max pair `ε_PN = GM/(r c²)`, max `β = v/c`, `|v| > 0.1c`
  flags, γ; shipped first and recorded in `PerfStats`/bench output.
- Relativistic ship thrust kinematics (`relativistic.md` §2.3): pluggable
  momentum kick behind the existing `external_accel` seam with a new config
  flag; inertia-only, no drag/speed clamp; collision keeps the conservative
  fallback + `β_rel > 0.1` diagnostic flag.

**Acceptance**

- Headless physics:
  - `pn_off_is_bitwise_identity`: all existing integrator tests pass
    bitwise and `cached_step_matches_uncached_bitwise` holds with PN off.
  - `periastron_precession`: two-body eccentric orbit PN on vs off matches
    `6π GM/[a(1−e²)c²]` within PN truncation; halving `h` quarters
    precession error; Newtonian run shows zero precession.
  - `pn_energy_bounded`: 1PN conserved diagnostic bounded, non-secular (the
    Newtonian energy diagnostic expected O(ε_PN) offset is gated on the flag).
  - `diagnostics_trigger` flags `>0.1c` and large `ε_PN` in a synthetic
    high-β scenario with no NaN.
  - `relativistic_thrust`: constant proper acceleration matches
    `c·tanh(αt/c)`; Newtonian limit reproduces `a·t` to O(β²); `|v| < c` for
    10⁶ steps with no clamp; velocity-addition round-trip and 0.9c vs -0.9c
    = 0.994c.
  - Performance test: PN enabled cost ≤ 3× Newtonian force cost at N≈254
    (documented, not CI-gated on absolute ms).
- No behavioural change to the default demo (PN default off), so no new
  required screenshots; bench log shows PN diagnostics column.

**Physics/precision traps**

- Never fold PN into `compute_accelerations` (position-keyed cache contract
  breaks). No PN cache; velocity changes every kick.
- PN kick is non-symplectic/non-reversible at O(ε_PN); do not claim energy
  conservation with the Newtonian diagnostic. Gate default-on behind
  validated tests, not precession alone.
- `PN` term must be gated by `r > 4·eps` and `GM/(r c²) < 1e-3`; handle
  close approaches without division blowups.
- `C` remains "used for relativistic checks, never as a clamp". No speed cap,
  drag, or terminal velocity in any path.
- `StepConfig`/`AccelCache` semantics and all existing re-exports unchanged;
  new config types carry defaults so old snapshots load.

### 2.5 Planet atmosphere shells

**Seam**

- Engine `render/atmosphere` module + custom Bevy material/WGSL extending
  `BodyRenderPlugin`/`BodyVisual` reconciliation (`body_render.rs`), using
  the frozen lighting preset ladder (`resolve_preset`): Medium/WebGL2 use the
  precomputed-LUT shell; Low uses the rim-glow halo quad; High adds the
  opt-in live ray-marched shell behind angular-size/frame-time gating.
- CPU-baked LUTs per atmosphere profile (headless-testable Rust, or build
  script) — transmittance/scattering/irradiance LUTs from
  `docs/research/atmosphere.md` §2; sun radiance from the frozen
  `StarLightProfile` values (Astraea 0.833 / Vesper 0.167 at 3e8 m, 5:1
  ratio). Planet centres come from f64 `FrameOrigin::to_local` as today.
- No physics changes: atmosphere is presentation-only and never affects
  `Body.radius`, collision, gravity or `FrameOrigin` semantics. Planet
  atmosphere profiles belong to demo content specs.

**Acceptance**

- Headless: `β = τ/H` derivation, Rayleigh/Mie phase normalisation and
  `g → 0` limit, sun-radiance normalisation and tint order, LUT UV
  round-trip, rim-glow weight dark on the exact night side, content
  validation for atmosphere profiles (unknown planet rejected).
- Screenshots/visual: Veyra at 6 R spawn framing shows blue-white rim on the
  Astraea limb, distinct warm rim toward Vesper, dark night limb, no halo on
  moons/asteroids; Corvina shows a visibly thicker hazier rim; two-star check
  shows secondary forward glow near Vesper (single-star evaluation fails);
  Low preset rim-glow present; no bloom spill above 1.5 threshold except
  forward-Mie spike; `lighting-spec` §7.1 checks still pass.
- Perf: 740M Medium 1080p p95 ≤ 16.6 ms with Veyra + Corvina in frame
  (lighting-spec §7.2 protocol); WebGL2 720p Scenes A/B/C render with no
  shader errors and shell pixels present (not a silent no-op); High fallback
  triggers measured and documented.

**Physics/precision traps**

- Do not use Bevy's `AtmospherePlugin` for the exterior shell (compute-gated,
  unavailable on WebGL2, Earth/Mars radii off by 8–26×); revisit only for
  surface frames (deferred, needs nested frames).
- LUTs are baked once per profile, never per frame or per star; no compute
  shaders in Medium/WebGL2 path.
- Shell radius must not become collision radius or `Body.radius`; LOD/preset
  caster rules stay presentation-only.
- Two-star radiance must use both stars, not dominant-star-only shortcuts;
  bloom threshold 1.5 contract is preserved.
- Origin rebasing: shell sphere placement uses the same `sync_body_transforms`
  path; no stale local positions.

---

## 3. Performance budget and measurement plan

Carry forward PLAN-v0.2 §3 (740M, native Vulkan, 1920×1080, release, vsync
off, p50/p95/max, scenes A/B/C). v0.3 adds:

| Workload | Budget / gate | Measurement |
|---|---|---|
| Networking link (client) | No frame-loop blocking; receive/encode work ≤ 0.2 ms p95 on render thread; interpolation buffer bounded | Channel/queue metrics in `PerfStats`; `--bench` column |
| Server authoritative tick (254 bodies, warp 1) | Fixed `h` per tick; log ms/tick p95 and snapshot encode ms; no wall-clock drift | `stellar-server --bench` CSV; headless integration test asserts determinism, not absolute ms |
| Combat (1 player + 1 frigate, ≤32 torpedoes) | Add ≤ 0.5 ms p95 physics at warp 1 | `PerfStats` phase breakdown |
| EVA (suit active, warp locked) | Suit micro-substep total ≤ 0.3 ms p95/frame; macro step budget unchanged | `PerfStats` phase |
| 1PN enabled (bench only) | ≤ 3× Newtonian force eval cost at N≈254; default off no cost | `--bench` bench output |
| Atmosphere shell | Medium p95 ≤ 16.6 ms with Veyra+Corvina in frame; WebGL2 720p ≤ 33 ms p95; Low fallback cheaper | lighting-spec §7.2 protocol + before/after table |
| GPU force trigger | Record `gpu-forces.md` triggers (force-loop share, pair-evals/s, N) every bench; **no prototype unless trigger fires** | `PerfStats`/`docs/perf-v0.3.md` |

Measurement plan: (1) record v0.2 final baseline first; (2) after each wave
re-run scenes A/B/C; record deltas in `docs/perf-v0.3.md`; (3) keep GPU
trigger metrics in every bench; (4) any regression >10% in a phase blocks
sign-off unless documented; (5) wasm/WebGL2 smoke after each engine render
change.

---

## 4. Concurrency reality and wave plan

Constraints (same as v0.2): run **≤ 3 concurrent agents**; each wave ≤ 3
independent tasks with **non-overlapping files**; one Bevy-heavy build at a
time (headless physics/server tests can run alongside; coordinate build slot;
use `CARGO_TARGET_DIR=/tmp/stellar-target-<task>` if lock contention). Every
wave ends with green physics/engine/server tests, a flyable demo run, and
screenshots when visual changes land. Only one task per wave owns each
crate's `lib.rs`/`mod.rs`, workspace `Cargo.toml`, and `stellar-demo/src/main.rs`.

### Pre-flight (orchestrator, no worker slot)

Freeze contracts in docs before Wave 1: reconcile ADR-0010/0011 on the shared
`PhysicsWorld.attitudes` table (one attitude store); adopt ADR-0009/0010/
0011 as the v0.3 contracts; define `content_digest` inputs and
`PROTOCOL_VERSION`; define the `stellar-save` extraction API; resolve the
`eva.md` vs ADR-0011 suit-integration disagreement in favour of ADR-0011;
note missing `terrain.md`/`animation.md`; update `docs/architecture.md` with
the v0.3 crate diagram (`stellar-net`, `stellar-save`, `stellar-server`,
`stellar-client`). No code edits concurrent with this.

### Wave 1 — Shared seams (3 tasks, 3 crates)

| Task | Owner files (non-overlapping) | Deliverable |
|---|---|---|
| **W1.1** Physics attitude side table | `crates/stellar-physics/src/{attitude.rs(new), world.rs, lib.rs}` | `BodyAttitude` + `PhysicsWorld.attitudes` `#[serde(default)]`, accessors/setters, identity default, roundtrip/snapshot-compat tests; single attitude source for ports/combat/EVA. Owns physics `lib.rs`. |
| **W1.2** Net protocol + budget spike | `crates/stellar-net/**` (new crate), workspace `Cargo.toml` | Protocol messages, postcard codec + stream framing/datagram tags, `quant`, `content_digest`, snapshot-budget test for pessimistic 254 bodies; decides fallback (a). No transport. |
| **W1.3** Engine frame stack | `crates/stellar-engine/src/{frame.rs(new), lib.rs, render/frame_origin.rs}` | `FrameId`/`SurfaceAnchor`/`FramePose`/`ActiveFrame`, `frame_pose`/`to_frame`/`from_frame`, `FrameOrigin` compatibility projection; frame/rebase tests. Owns engine `lib.rs`. |

Exit gate: attitude tests green; budget spike result recorded in ADR-0009
follow-up note; frame tests green and v0.2 screenshot parity unchanged.

### Wave 2 — Suit physics, save extraction, atmosphere (3 tasks)

| Task | Owner files | Deliverable |
|---|---|---|
| **W2.1** Physics suit + surface + tether | `crates/stellar-physics/src/{suit.rs(new), surface.rs(new), tether.rs(new), lib.rs}` | `Kind::Agent`, `SuitState`/`SuitIntent`, ≤1/60 s suit substep, sphere `SurfaceProbe`, walk controller, tether constraint, tests §2.3. Owns physics `lib.rs`. |
| **W2.2** Bevy-free save crate | `crates/stellar-save/**` (new crate), workspace `Cargo.toml`; `crates/stellar-engine/src/{snapshot.rs, Cargo.toml}` | Extract ADR-0007 envelope/section registry/bitwise JSON codec to headless crate; `stellar_engine::snapshot` re-exports; roundtrip/replay tests unchanged. |
| **W2.3** Atmosphere shells | `crates/stellar-engine/src/render/{atmosphere.rs(new), mod.rs, body_render.rs}` + shader/assets under engine | CPU-baked LUTs + Bruneton-style shell material, Low rim-glow fallback, preset wiring; headless LUT/phase/radiance tests; screenshots. Owns `render/mod.rs`. |

Exit gate: suit/walk tests green; engine still compiles/tests via shim;
atmosphere screenshots vision-verified and Medium/WebGL2 perf recorded.

### Wave 3 — Combat physics, dedicated server, engine net glue (3 tasks)

| Task | Owner files | Deliverable |
|---|---|---|
| **W3.1** Physics combat core | `crates/stellar-physics/src/{combat.rs(new), contact.rs, collision.rs, lib.rs}` | `CombatState`/`ShipRecord`/modules/shields/damage, `apply_hull_edit` + `AccelCache` invalidation, `Kind::Projectile`/`WeaponHit`/filters, phaser ray + torpedo PN guidance, tests §2.2. Owns physics `lib.rs`. |
| **W3.2** Dedicated server | `crates/stellar-server/**` (new crate), workspace `Cargo.toml` | `quinn` endpoint, session manager/lobby/codes, per-session fixed-step `PhysicsWorld` thread, input validation/snapshot emission, server-owned `stellar-save` saves, headless integration tests §2.1. |
| **W3.3** Engine net glue | `crates/stellar-engine/src/{net/mod.rs, net/input.rs, net/replication.rs (new), lib.rs, Cargo.toml}` | `NetMode` gate, seq'd input/reliable event handling, snapshot buffer + interpolation clock with slew/snap, skew detection; tests with synthetic snapshots. Owns engine `lib.rs`/`Cargo.toml`. |

Exit gate: combat headless suite green (incl. snapshot replay);
server 10k-tick fixed-step session deterministic; engine replication tests
green; demo still flyable offline.

### Wave 4 — Relativity, client link, EVA engine camera (3 tasks)

| Task | Owner files | Deliverable |
|---|---|---|
| **W4.1** Physics 1PN + diagnostics | `crates/stellar-physics/src/{pn.rs(new), integrator.rs, lib.rs}` | Diagnostics + `PnConfig`-gated stage kick + additive stepping entry, relativistic thrust momentum kick, tests §2.4; PN-off bitwise identity. Owns physics `lib.rs`. |
| **W4.2** Client transport crate | `crates/stellar-client/**` (new crate), workspace `Cargo.toml` | Background tokio thread, native `quinn` link, Wasm WebTransport link/gating, channel `NetLink` tx/rx, reconnect/resync from server full state; tests/mocks for loopback. |
| **W4.3** Engine EVA camera/frame policy | `crates/stellar-engine/src/{eva.rs(new), lib.rs}` | Frame selection policy with hysteresis, first-person camera in active frame, suit presentation bridge, rebase continuity tests. Owns engine `lib.rs`. |

Exit gate: 1PN-off identity suite green and PN validation tests recorded;
client loopback connects to server and receives snapshots; frame/camera
continuity tests green.

### Wave 5 — Demo networking + combat presentation + soak suite (3 tasks)

| Task | Owner files | Deliverable |
|---|---|---|
| **W5.1** Demo net/lobby integration | `crates/stellar-demo/src/{main.rs, net.rs(new)}` | Wire `stellar-client`/engine net, lobby/join UI, `NetMode`, `--net` flags, interpolation rendering; native QUIC + wasm WebTransport smoke; screenshots. Owns demo `main.rs`. |
| **W5.2** Engine combat presentation plugin | `crates/stellar-engine/src/{combat.rs(new), lib.rs}` | `CombatPlugin`: module/wreck/shield/beam/torpedo visuals + HUD-facing state; no physics writes; engine tests. Owns engine `lib.rs`. |
| **W5.3** Cross-feature soak suite | `crates/stellar-physics/tests/**` (new integration tests only) | Long-run determinism/replay across combat+suit+attachments+PN-off; 0.99c/1e-6c contact matrix preserved; snapshot mid-combat/mid-EVA roundtrip. |

Exit gate: two-client LAN session works from demo; combat visuals verified
on a scripted scene; soak suite green.

### Wave 6 — Demo EVA + combat content + hardening (3 tasks)

| Task | Owner files | Deliverable |
|---|---|---|
| **W6.1** Demo EVA + surface walk | `crates/stellar-demo/src/{main.rs, eva.rs(new)}` | Suit entry/boarding by capture, first-person camera/frame stack, tether, Veyra sphere walk, warp lock, HUD; `eva`/`surface-walk` screenshots. Owns demo `main.rs`. |
| **W6.2** Demo combat content/specs | `crates/stellar-demo/src/{ship_specs.rs(new), system.rs}` + content TOML | Ship class specs for player flagship + one AI frigate, module layouts mapped to hull geometry, content validation; no `main.rs` edits. |
| **W6.3** Server/client hardening | `crates/stellar-server/**`, `crates/stellar-client/**` (owned files only) | Reconnect/resync, desync/skew detection tests, loss/duplicate/reorder stress, warp policy/cap docs, wasm WebTransport CI check. |

Exit gate: EVA screenshots vision-verified; combat content loads via
validator; network stress tests green.

### Wave 7 — Demo combat slice, perf/verification, release (3 tasks)

| Task | Owner files | Deliverable |
|---|---|---|
| **W7.1** Demo combat playable slice | `crates/stellar-demo/src/{main.rs, combat_hud.rs(new)}` | Fire phasers/torpedoes, shields/module HUD, module destruction/wreck rendering, AI frigate engagement; combat screenshots. Owns demo `main.rs`. |
| **W7.2** Perf re-measurement + wasm checks | `docs/perf-v0.3.md` (new), bench harness files only | Final 740M table (scenes A/B/C + combat/EVA/net/atmosphere), WebGL2 smoke, GPU trigger log; no engine API changes. |
| **W7.3** Docs/ADRs/verification/index | `docs/verification-v0.3-*.md`, `docs/adr/0009`–`0011` status updates, `docs/architecture.md`, `PLAN.md` drift pass | Acceptance evidence, ADR statuses, requirement tick list (only after tests + vision verification), release checklist. |

Exit gate: v0.3 budget met or documented deviation; all acceptance
screenshots vision-verified; release checklist (4 targets build, tests pass,
`Cargo.lock` committed) then tag v0.3.0.

---

## 5. What must NOT change in v0.3 (stable contracts)

Carry forward PLAN-v0.2 §5 unchanged, plus:

1. **`stellar-physics` crate boundary.** Still Bevy-free, network-free, and
   filesystem-free (std + glam + serde + thiserror only); no `quinn`/tokio/
   Bevy in its tree. New crates `stellar-net`/`stellar-save`/`stellar-server`/
   `stellar-client` must respect the headless rule (`stellar-server` has no
   Bevy dependency).
2. **Authoritative state and SI f64 contract.** Barycentric f64 SI; wire
   snapshots are quantized render-only; saves are unquantized f64; no speed
   limit/drag/terminal velocity; `C` never a clamp.
3. **`StepConfig`/integrator semantics.** Yoshida-4 weights/order,
   3-force-eval stepping, `AccelCache` position+softening contract, impulse
   `a·dt` unchanged. PN/combat/suit use new config types and additive
   stepping paths, never required `StepConfig` fields. `Body` struct/serde
   shape unchanged (`attitudes`/`combat`/`suits`/`tethers` are side tables).
4. **`FrameOrigin`.** API/semantics unchanged; `ActiveFrame`/`FrameId` are
   additive projections; origin is presentation-only and never feeds back
   into physics. Frames are derived, never serialized (only selection policy/
   anchors as content).
5. **Lighting preset system.** `resolve_preset` table and lighting-spec
   contracts unchanged; atmosphere adds shells within the resolved preset
   with Low fallback; no parallel lighting path.
6. **Shared physics API surface and re-exports.** Existing signatures stay
   source-compatible; `stellar_engine::physics` and
   `stellar_engine::snapshot` paths keep working; new APIs are additive.
7. **Demo/engine split and release pipeline.** Engine never depends on demo;
   content in demo; four-platform CI/artifacts and `Cargo.lock` policy
   unchanged; demo flyable at every merged wave.

---

## 6. Verification artifacts per wave

- Headless test logs: physics tests (attitude/suit/combat/1PN/soak), `stellar-
  net` codec/budget, `stellar-save` roundtrip, `stellar-server` session
  integration, engine frame/net/combat tests, client loopback tests.
- Screenshots via demo `--scenario <name> --screenshot <path>`:
  - Wave 1: frame-stack parity captures (no visual regression vs v0.2).
  - Wave 2: atmosphere Veyra/Corvina two-star scenes, Low fallback.
  - Wave 3/4: none required (headless seam changes); bench logs.
  - Wave 5: multiplayer scene captures (two clients), combat presentation
    scene.
  - Wave 6: `eva`, `surface-walk`.
  - Wave 7: combat engagement scene + HUD.
- Each screenshot checked by the vision advisor and written to
  `docs/verification-v0.3-*.md` before ticking any `requirements.md` box
  (target boxes: Online support (co-op) partial/complete for first cut;
  Ship combat partial; Seamless EVA partial; First person walking partial;
  appropriate precision / n-body unchanged; high fidelity lighting
  improved; relativistic kinematics partial via diagnostics/flag-gated 1PN;
  GPU force kernel explicitly not claimed unless triggered; terrain,
  economy, quests, animation remain unticked).
- Perf table in `docs/perf-v0.3.md` with the GPU trigger log and honest
  hardware scope ("60 FPS on local 740M at Medium" only).
