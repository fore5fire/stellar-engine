# Stellar Engine — v0.4 Milestone Plan (sketch)

- **Status:** Sketch for later wave detail; no code changes in this document.
- **Date:** 2027-01-07
- **Baseline:** v0.2 contracts frozen; v0.3 seams landed or landing (attitude
  table, frame stack, suit/EVA actor, combat physics core, dedicated server +
  client link, `stellar-save`, atmosphere, `stellar-scripting` per ADR-0013).
  v0.4 turns those seams into **shipped, content-driven gameplay** and adds
  terrain, quests/dialogue, economy and the launcher. PLAN-v0.2/v0.3 §5 frozen
  contracts stay in force.
- **Inputs read:** `requirements.md`, `PLAN-v0.2.md`, `PLAN-v0.3.md`,
  ADR-0009/0010/0011/0012/0013, and `docs/research/{ship-modules,eva,
  terrain,quests,dialogue-schema,factions,economy,launcher,scripting,
  animation,mining,scanning,attitude}.md`.

> **Doc drift to fix in a docs pass, not here:** `docs/architecture.md` still
> shows three crates and pre-v0.2 data flow (no `stellar-save`/`stellar-net`/
> `stellar-server`/`stellar-client`/`stellar-scripting`); `PLAN.md` milestone
> list stops at M1; ADR-0010's `ShipRecord::frame` is superseded by the shared
> `PhysicsWorld.attitudes` table (PLAN-v0.3 §0); ADR-0011's §4.2 table still
> routes mesh terrain to v0.4 while `terrain.md` specifies a heightfield
> backend — v0.4 follows `terrain.md`.

---

## 0. The one architectural decision v0.4 must get right

**Make gameplay one Bevy-free, world-owned, deterministic layer over the
physics kernel: a single typed event bus + single-writer managers + a command
queue, with all content as validated data and scripts as hook-only.**

Concretely:

- A headless gameplay core (new crate `stellar-gameplay`, re-exported through
  the engine) owns `GameState` with typed sections: quests/dialogue runtime,
  faction/reputation, economy markets/haulers/wallets, cargo holds, and
  bookkeeping counters. It depends only on `stellar-physics` + `stellar-save`
  types (no Bevy, no Rhai, no network) so the dedicated server runs the same
  managers as the demo.
- **One typed event bus.** Combat (`DamageEvent`), docking (`Attachment`),
  trade, hailing, quest transitions and terrain/scan facts are events emitted
  by their owning systems at a fixed point in the substep order. Managers are
  the only writers of their section; consumers never poll each other's
  internals. Events are drained in a fixed, documented order per substep and
  never straddle a snapshot boundary.
- **Commands, not mutation.** Gameplay, UI and scripts emit commands
  (`ShipIntent`, `BuyCommand`, `StartDialogue`, `ModuleRepair`) applied at
  substep boundaries through physics-owned helpers (`apply_hull_edit`,
  `world.remove`, port/attachment capture). Nothing outside
  `stellar-physics` writes `Body` fields, `external_accel` or render
  `Transform`s. Scripts (Rhai, ADR-0013) are event handlers and tuning reads,
  never authority and never per-substep hot loops.
- **Content is data.** Ship/module specs, dialogue/quest JSON, faction and
  market tables, terrain profiles and script bindings load once through one
  validator with a `content_spec_version`; unknown ids or malformed trees are
  typed load errors, never silent skips. Saves store ids, seeds and manager
  state in the `stellar-save` envelope — never geometry or derived caches.
- **Time is physics time.** Economy ticks fire on `step_count % N`, quest and
  hauler decisions happen at ticks/substep boundaries, and any randomness is a
  counter-keyed PRNG stored in `GameState`. Wall clock exists only in the
  launcher.

If v0.4 gets this wrong — each feature growing its own event hook, economy
pricing from `Time::delta_secs`, quest flags in Bevy components or scripts,
dialogue mutating the world directly — then co-op authority, save migration,
replay determinism and content authoring (requirements' "add content without
engineering") all need a second rewrite.

---

## 1. Feature ranking (six for v0.4)

| Rank | Feature | Why this rank | Unblocks |
|---|---|---|---|
| 1 | **Ship modules, combat and destruction shipped** (ADR-0010: player ship + AI frigate content, modules/shields/phasers/torpedoes, module loss, wreck, combat HUD) | Largest unmet player-facing requirement; consumes the v0.3 combat core and forces the `DamageEvent` bus + ship content validator early; combat objectives are what quests, salvage and cargo modules need. | Quest combat objectives, economy cargo modules, station/structure damage later |
| 2 | **EVA shipped** (ADR-0011: suit free-fly, tether, sphere walking on body/station exterior, first-person camera, mag-boots/plating, boarding via capture gates) | Requirement "seamless EVA" + first-person walking; consumes frame stack and suit actor, proves frame/rebase continuity with real content, and is the walking layer terrain sits on. | Terrain walking, on-foot interaction, interiors/vehicles later |
| 3 | **Terrain** (`terrain.md`: `SurfaceProbe::Heightfield` backend, one baked patch per body on Veyra, chunked LOD + skirts, biome tint from content `ScanProfile`) | Most visible world-fidelity jump and the last big "world (nature)" requirement; replaces only the probe backend behind ADR-0011's seam and is seed-derived/deterministic. Ranked below EVA because walking must exist to experience it. | Surface exploration, scan/biome agreement, vehicles/mining craters later |
| 4 | **Quests, dialogue, factions and hailing** (`quests.md`, `dialogue-schema.md`, `factions.md`: data-driven JSON core, typed events, integer reputation, hailing gates, `"quests"` snapshot section) | Content spine that ties docking, combat and trade into a game loop; cheap in code, expensive to retrofit. Ranked 4 because its first objectives need combat + cargo events, and its scan/mine objectives wait for v0.5 producers. | Content packs, scan/mining objectives later, faction trade gates |
| 5 | **Economy** (`economy.md`: stations as markets, 8 markets, u64 credits, stock-vs-target pricing on fixed ticks, cargo holds as modules, 8 visible hauler NPCs reusing docking capture) | Requirement "trade, money, cargo"; forces the time/tick determinism rule and cargo mass accounting. Ranked 5 because it depends on cargo modules, docked hauler flight and quest deliver objectives; content-tunable after core lands. | Mining/scanning producers (v0.5), discovery payouts, hauling loop |
| 6 | **Launcher with auto-update** (ADR-0012: `stellar-updater` headless core + `stellar-launcher` eframe shell, signed manifest, atomic swap, health/rollback) | One isolated requirement checkbox with no gameplay dependency and no player-facing loop; safe to land in any wave (including Wave 1) as its own crate pair. Ranked last by leverage, not by difficulty. | Distribution only; no gameplay dependency |

### Explicit deferrals to v0.5+

| Candidate | Decision | Reason / trigger to revisit |
|---|---|---|
| **Animation** (rigged models, blend graphs, IK, lip sync) | v0.5 | `animation.md` §9 sequences it after terrain and a character plugin; no cleared rigged assets. Trigger: EVA + terrain walking screenshots on file. |
| **Mining and scanning systems** (full detect→survey→detailed tool, extraction, craters) | v0.5 | Producers that feed economy/quests; v0.4 uses static `ScanProfile` content for terrain biomes only. Trigger: terrain biome function stable. |
| **Station/ship interiors, doors, multi-room frames, interior lighting** | v0.5+ | Needs mesh/room colliders, `FrameId` extension, portal/occupancy logic. v0.4 EVA is exterior/hull + planetary sphere/heightfield only. |
| **Vehicles, shuttle-in-cargo-bay, atmospheric flight/re-entry** | v0.5+ | Needs vehicle actors on terrain, interior colliders and a drag model that is explicitly configured (never a global clamp). |
| **Multiple suits/NPCs on foot, hand-to-hand combat** | v0.5+ | Needs `agent_vs_agent` contacts, animation and network authority for agents. |
| **Torque/attitude dynamics** (inertia tensor, off-axis mass loss, tidal spin) | v0.5 | `attitude.md` §9; v0.4 needs only kinematic attitudes; adding `inertias` later is an additive side table. |
| **Torpedo proximity fuse/splash, shield-bubble interception, debris fragmentation** | v0.5 | ADR-0010 §4.4/§6, `combat-balance.md` §5.2; v0.4 keeps contact-solver and damage model frozen. |
| **Station/structure demolition** | v0.5 | Same `ShipRecord` shape can key stations later; needs content + debris budget; markets leave/relocate policy untested in v0.4. |
| **Terrain beyond one patch per body**: streaming tiles, global spherical terrain, water/vegetation/props, shadows/AO, thermal erosion, ship-terrain collision | v0.5+ | `terrain.md` §9; v0.4 must not leak these into the probe or generation code. |
| **Net prediction/reconciliation, co-op quest/economy replication beyond v0.3's first cut, interest management** | v0.5+ | `stellar-gameplay` runs on the server from day one, but client prediction stays deferred per ADR-0009 D4. |
| **Launcher extras**: delta updates, beta/nightly channels, automatic launcher rollback, binary code signing | v0.5+ | ADR-0012 deferred list; stable channel + atomic swap + health rollback is the v0.4 scope. |
| **GPU force kernel, raytracing, point lights, auto-exposure** | Trigger-gated / never in v0.4 | Unchanged from v0.3; consume frozen preset ladder and measured triggers. |

---

## 2. Feature sketches (to be fleshed out by later waves)

### 2.1 Ship modules and combat
- **Seam:** `stellar-physics::combat` (ADR-0010) + `CombatPlugin` reading `PhysicsState` only; ship specs/module layouts as validated demo content; `DamageEvent` wired into the gameplay bus; `apply_hull_edit` remains the only mass/radius edit.
- **Acceptance headline:** snapshot replay bitwise across module loss; shield→module→hull damage order; wreck replaces hull through `remove`/`add`; phaser hit hits the right module; HUD shows modules/shields/facing; `combat`, `shield-hit`, `wreck` screenshots vision-verified; combat adds ≤ 0.5 ms p95 at warp 1.
- **Traps:** never edit `Body.mass`/`radius` directly (stale `AccelCache`); no RNG hit rolls; torpedoes never merge; wreck velocity copied bitwise; ship `BodyId` churn preserved through snapshot.

### 2.2 EVA
- **Seam:** ADR-0011 frame stack + `Kind::Agent` suit micro-substep; `SuitIntent` from existing input; first-person camera in `ActiveFrame`; boarding via existing capture gates; `SurfaceProbe` sphere backend shared with `surface_radius`.
- **Acceptance headline:** frame switch leaves physics bitwise identical and camera continuous; suit inherits ship velocity, walks the sphere without tunneling; tether one-sided and never pulls through terrain; warped lock to 1 in demo; `eva`, `surface-walk`, `tether` screenshots verified.
- **Traps:** authoritative state stays barycentric f64; never integrate in body/surface-local frames; rotate-surface motion is contact (`ω × r`), not a gravity term; suit is skipped by the n-body step.

### 2.3 Terrain
- **Seam:** `SurfaceProbe::Heightfield` in `stellar-physics` (analytic bilinear height + gradient normal + conservative swept sampling); `TerrainProfile` content + seed-derived bake; chunked LOD + skirts in the engine; biome tint from content `ScanProfile`.
- **Acceptance headline:** headless bake + height/normal lookup + swept-walk tests; one patch on Veyra in `Surface` frame; visuals and handheld/biome function agree; render budget met at Medium 1080p (Scene D), Low/WebGL2 fallback by coarser step not missing chunks.
- **Traps:** baked grid is the only authority (fBm is pre-erosion shape); `surface_radius` and terrain datum share one lookup; visual LOD never feeds collision; terrain is pressure-not-shadow-caster in v0.4; no physics radius override.

### 2.4 Quests, dialogue, factions, hailing
- **Seam:** pure data-driven core in the gameplay layer + thin Bevy plugin; JSON dialogue/quest trees with closed condition/effect enums (no code/string expressions); integer clamped reputation with data-driven propagation; hailing bound to `BodyId`, gated in f64 distance/docking state; `"quests"` `SnapshotSection`.
- **Acceptance headline:** JSON validation errors/warnings; dialogue tree and quest state-machine tests; single-writer transitions from bus events; `"First Survey of Veyra"` slice limited to v0.4 producers (dock/combat/deliver); hailing UI + dialogue screenshots.
- **Traps:** active dialogue sessions are not saved (close `interrupted` on load); no wall-clock or transform-gated conditions; reputation only from authored deltas; content version mismatch is a typed load error.

### 2.5 Economy
- **Seam:** markets at stations, producer/consumer planet profiles, `u64` credits, cargo holds as ship modules (mass-aware via `apply_hull_edit`), price = f(stock, target) rounded once, tick on `step_count % N`, haulers as ordinary bodies using existing capture/autodock.
- **Acceptance headline:** deterministic price/tick tests across warp; wallet/stock ledger exact with `u64`; hauler route + dock/load/unload loop test; snapshot round-trip mid-trade; market panel screenshot docked.
- **Traps:** no f64 money; price only on ticks, never per trade; economy reads no wall clock; hauler decisions only at ticks/dock events; mining/scanning feed in via the §9 contract only.

### 2.6 Launcher
- **Seam:** new `stellar-updater` (headless: manifest parsing, Ed25519 + SHA-256 verification, hardened tar extraction, atomic pointer, rollback state machine) and `stellar-launcher` (`eframe` window); release workflow uploads `latest.json` + `.sig`; demo writes `STELLAR_HEALTH_FILE` after first frame; saves live outside install tree.
- **Acceptance headline:** ADR-0012 D10 headless suite (tampered/wrong-key/missing-sig, traversal, no-downgrade, torn write, health rollback, offline launch, staged self-update); native smoke installs a test release and rolls back a broken build; wasm build explicitly has no launcher.
- **Traps:** signature verified before parsing; checksum is not authenticity; no privilege escalation, telemetry or game-embedded updater; never replace a running binary; rollback only to a previously healthy version.

---

## 3. Sequencing and verification (sketch)

Waves stay ≤ 3 agents / non-overlapping files; one Bevy build slot. Suggested
order: **Wave 1** gameplay core + event bus + content validator, and (parallel,
isolated) `stellar-updater`/launcher skeleton. **Wave 2** combat content +
DamageEvent wiring; EVA demo content. **Wave 3** terrain probe + bake +
rendering; quest/dialogue core + vertical slice. **Wave 4** economy + haulers;
hailing UI; launcher signing/rollout. **Wave 5** integration, perf re-measure,
verification docs and requirement ticks.

Every wave: green headless tests (`stellar-physics`, gameplay core, updater),
a flyable demo, and vision-verified screenshots written to
`docs/verification-v0.4-*.md` before ticking `requirements.md`. Perf carries
forward PLAN-v0.2/0.3 budgets (740M Medium 1080p p95 ≤ 16.6 ms) plus a new
Scene D (surface walk), and records GPU-force triggers every bench. v0.4 must
NOT change PLAN-v0.3 §5 frozen contracts; additions are additive side tables,
new config types and new crates (gameplay core Bevy/Rhai/network-free).
