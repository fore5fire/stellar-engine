# NPC Combat AI: Targeting, Engagement Ranges, Weapon Use, and `ShipIntent`

**Status:** Research specification; no engine or demo code changed.
**Scope:** The tactical layer for NPC ships: deterministic target selection,
engagement manoeuvring, phaser/torpedo fire control, and the per-ship
`ShipIntent` adapter. It extends `docs/research/npc-behaviours.md` §3.5 and
the existing `NpcController`/`NpcState` seam.

**Authority and current-state caveat.** Weapon execution follows
`docs/adr/0010-ship-modules.md`, `docs/research/combat-runtime.md`, and
`docs/research/combat-balance.md`. The older NPC brief and `npc.rs` describe
manoeuvring-only, event-driven combat and say weapons are not modelled;
this brief supplies the missing tactical fire-control contract without
claiming that the weapon runtime or per-ship intent store is implemented.
No damage, cooldown, contact, or projectile rule is redefined here.

## 1. Decision contract

For each NPC and each physics substep, before `world.step(dt)`, evaluate:

```text
intent = f(world, combat_state, faction_view, ship_id, npc_state,
           combat_config, step_count, pending_sim_events)
```

All positions, velocities, aim directions, and range calculations are
barycentric/f64. Iteration is in `BodyId` order and weapon requests in
`(ModuleId, tube)` order. There is no wall clock, render state, `HashMap`
iteration, or hit roll. Target selection needs no RNG; any future random
policy must use the per-NPC seeded RNG already stored in `NpcState`.

The output is exactly one generalized `ShipIntent` per ship in a
`BTreeMap<BodyId, ShipIntent>`, selected by the existing arbiter. Human
override remains player-only. NPC priority is unchanged:

```text
Safety/Abort > Flee > Combat > Mission > Hold
```

Only `Combat/Engage` may emit weapon requests. Safety, flee, mission, hold,
and break-off emit an empty combat intent; a latched target during preemption
must not cause stale shots. Flight intent and weapon requests are separate
fields: firing never adds thrust and never bypasses attitude, gravity,
contact, or the integrator.

`NpcState` retains the active target, combat FSM, entry step, and integer
clear timers. Weapon cooldowns, aim, ammo, shields, and projectile state stay
in authoritative `CombatState`, not in a second AI copy. `ShipIntent` and
pending requests are not snapshot state; `external_accel` is zero on load.

## 2. Target selection

### 2.1 Eligibility

A candidate is eligible only when it:

1. is a live `Kind::Ship` with a `ShipRecord`, not the NPC itself, and is not
   a wreck, destroyed hull, or docked/pinned ship;
2. is hostile to the NPC under the current faction view:
   - NPC versus NPC: the directed faction relation has `stance == Hostile`;
   - NPC versus player: `aggression == Always`, or
     `aggression == HostileBandOnly` and the player's current band is
     `hostile`; `aggression == Never` is never eligible;
3. is inside the NPC's perception envelope at a fresh `Detect`; and
4. has at least one equipped weapon remaining. An offline weapon can be
   tracked but cannot fire.

A logged `CombatEngage` request is an input to the selector through the
simulation event/command stream, not a direct AI action. It cannot bypass
the `Never`, destroyed, wreck, or docked guards. Arbitration of a hostile
hail against a non-hostile band remains a faction/quest policy decision.

### 2.2 Sticky, ordered choice

At a fresh `Detect`, scan candidates in ascending `BodyId` order and choose
the first eligible candidate. Do not score by distance, HP, or float utility.
While a target remains valid and inside the exit envelope, retain it even if
a lower-ID candidate appears; this prevents target chatter. Invalid stance,
destruction, or docking clears it immediately. Loss of perception starts the
existing `combat_clear_dwell_steps` timer and leads to `BreakOff`, never blind
pursuit of a stale position. A safety `TargetLost` event still has priority
over all combat behaviour.

## 3. Engagement ranges and hysteresis

Ranges are content/configuration, not new physics constants. The defaults
below come from `combat-balance.md`; per-ship content may override them.

| Quantity | Default / rule | AI use |
|---|---|---|
| Perception, phaser-capable ship | Maximum equipped phaser range; reference `1.0e7 m` | Fresh target acquisition |
| Perception, torpedo-only ship | Torpedo AI launch range; reference `3.0e4 m` | Fresh target acquisition |
| Target exit envelope | `1.25 * perception` | Retain target only until this is exceeded for the clear dwell |
| Phaser full-damage knee | `2.0e5 m` | Falloff information, not a minimum range |
| Phaser hard range | Each bank's `max_range`; reference `1.0e7 m` | No AI fire at `range >= max_range` |
| Phaser preferred standoff | Configured; reference `1.0e6 m` | Velocity-matched engagement point, not a fire cutoff |
| Torpedo AI launch band | Reference `3.0e4 m` | Additionally require capture forecast below |
| Torpedo capture gate | `P_hit >= 0.25` and `v_t * Omega > v_perp` | Hold launch otherwise |
| Phaser aim tolerance | `< 0.0087 rad` (0.5°) | Plus the authored mount arc |
| Clear dwell | Existing NPC config; default 3 substeps | Break-off/de-escalation hysteresis |

The old illustrative 3–5 km standoff is not a combat requirement. Phasers
have no minimum range, while very close torpedo launches have arming and
collision risk. A torpedo-only ship's configured standoff must be inside its
launch band; a mixed ship normally engages at the phaser standoff and uses
torpedoes only in the close band.

## 4. Combat FSM and guidance

Retain the existing phases: `Detect → Acquire → Intercept → Engage →
BreakOff`.

| Phase | Behaviour |
|---|---|
| `Detect` | Scan on the NPC decision tick; emit no fire requests. |
| `Acquire` | Select/stick to a target and compute a predicted intercept point. |
| `Intercept` | Use the shared intercept + PD + gravity compensation law, with the braking cap and proportional navigation only as a lateral add-on. Enter `Engage` when the target is inside the weapon engagement envelope and relative speed is manageable. |
| `Engage` | Hold the configured standoff/relative velocity while running weapon fire control every substep. Hull attitude PD brings mounts into arc; it does not replace weapon aim. |
| `BreakOff` | Brake and separate, emit no fire, and wait for the clear dwell. Resume only through a fresh `Detect`. |

Pure pursuit of the target's current position is only a degraded fallback.
Combat never authorises ship docking/capture gates, teleportation, velocity
overwrites, or gravity exemption. Safety/well-capture guards remain active
from every phase.

## 5. Weapon use

The AI emits **requests**; the combat resolver remains authoritative. AI may
inspect readiness to avoid wasteful requests, but it never directly changes
cooldowns, ammo, HP, shields, shot IDs, or projectile bodies.

For each equipped weapon in `(ModuleId, tube)` order:

1. Skip destroyed, offline/unpowered, not-ready, empty, or over-cap weapons.
   The resolver checks these gates again against substep-start state.
2. **Phaser:** aim at the target's current hull position at the fire instant;
   hitscan lead is not required and renderer beam delay is irrelevant. Require
   range, mount arc, converged aim, and a clear predicted ray whose nearest
   ship hit is the intended target. Hold fire if a planet or friendly ship
   obstructs it. At most one shot per hardpoint per substep is allowed.
3. **Torpedo:** use a lead/intercept solution that accounts for inherited
   shooter velocity, then proportional-navigation guidance after launch.
   Require the close launch band, capture condition, `P_hit >= 0.25`, an
   available tube with ammo, and the per-ship in-flight cap. Validate the
   launch/intercept path against immediate collision and well-capture
   hazards. The forecast is never converted into a random hit roll.
4. Emit one discrete request per eligible hardpoint/tube. Multiple ready
   weapons may be requested in deterministic order; the resolver enforces
   the one-shot-per-key-per-substep limit and all ammo/cooldown rules.

Phasers target ships only in the current v0.3 weapon plan; wrecks and
projectiles are not AI targets. Torpedo launch remains an ordinary physics
body with arming, contact impulse, guidance, and expiry rules.

## 6. `ShipIntent` integration

The current single, frame-scoped player `ShipIntent` has no combat fields.
The required additive shape is conceptual:

```text
ShipIntent {
    // existing thrust, attitude_rate, boost, and non-combat edges
    combat: CombatIntent,
}

CombatIntent {
    requests: BTreeMap<(ModuleId, Option<u16>), FireRequest>,
}

FireRequest {
    request_id: u64,       // monotonically increasing per request key
    target: BodyId,
    aim_local: Vec3d,      // f64 hull-local desired unit direction
}
```

`None` is the phaser key and `Some(tube)` is a torpedo tube. For NPCs,
`request_id = step_count` is sufficient because a key can be requested at
most once per substep; human frame edges use their stable edge counters.
The adapter deduplicates older/duplicate IDs. Adding a request map means the
generalized per-ship intent need not remain `Copy`; that is an implementation
consequence, not permission for a side channel.

The combat adapter converts new request IDs into per-substep fire requests
in `(shooter BodyId, ModuleId, tube)` order. It does not merge continuous
thrust or attitude fields with weapon requests. Human producers remain
frame-sampled, but their fire edges enter the same stable per-substep queue;
NPC producers run directly inside the substep loop. Warp or repeated render
frames must not duplicate a request.

The fixed schedule is:

1. At the substep boundary, advance weapon/shield timers.
2. Read live world/combat/faction state and produce all NPC intents.
3. Let the per-ship arbiter select one intent; apply flight acceleration and
   enqueue only newly identified fire requests.
4. Resolve fire requests in deterministic order, including phaser rays and
   torpedo launches, against substep-start state.
5. Run existing torpedo guidance/contact integration, damage commit,
   cascades, destruction, and cleanup. Snapshot only after the complete
   substep.

## 7. Required acceptance tests

These are proposed tests, not claimed results. Pure selector/fire-control
tests belong beside the NPC core or in `crates/stellar-demo/tests/combat_ai.rs`;
resolver/replay integration belongs in `crates/stellar-physics/tests` and
`crates/stellar-engine/tests/combat_replay.rs`.

| Test | Required assertion |
|---|---|
| `target_selection_is_body_id_ordered` | Shuffling candidate input does not change the lowest eligible `BodyId`; an existing valid target remains sticky. |
| `target_selection_player_aggression_matrix` | `Never`, `Always`, and `HostileBandOnly` behave exactly, including the `-40` hostile-band boundary; non-ships, wrecks, self, and docked ships are skipped. |
| `engagement_range_hysteresis` | Entry at the perception limit is accepted; exit requires exceeding `1.25 * limit` for the integer dwell, with no target flapping. |
| `weapon_range_boundaries` | Phaser full-damage knee is exact, no shot occurs at/above `max_range`, and torpedo AI holds outside the configured launch band. |
| `combat_fsm_preemption_and_breakoff` | Safety/flee preempt combat and suppress fire; clear dwell is integer-based; re-entry requires a fresh `Detect`. |
| `phaser_fire_control_uses_current_aim` | Current-position aim, arc, 0.5° tolerance, traverse, range, and nearest-hit/friendly-obstruction checks are enforced without lead or RNG. |
| `torpedo_fire_control_uses_capture_forecast` | Inherited velocity and lead are included; low `P_hit` or insufficient turn authority holds launch; actual hits remain contact-solver facts. |
| `weapon_gates_have_no_failed_shot_side_effects` | Destroyed/offline/unpowered weapons, cooldown, empty tubes, and in-flight cap produce no ammo use, shot ID, cooldown reset, or damage. |
| `ship_intent_arbiter_and_fire_dedup` | Exactly one intent per ship/substep, empty combat outside `Engage`, and duplicate/stale request IDs cannot fire twice across frames or warp. |
| `combat_ai_replay_bitwise` | 1000 fixed substeps, including save/load during `Engage` with a projectile in flight, reproduce intents, requests, shots, and state bitwise. |
| `combat_ai_warp_invariance` | The same fixed substep input script at warp 1 and warp 100 produces the same substep-state sequence. |

## 8. Non-goals

This brief does not add a damage model, random accuracy, proximity fuses,
splash damage, shield interception, module debris, attitude torque, or a new
player control scheme. Exact arcs, traverse rates, standoffs, and clear-dwell
values remain content tuning; shield-aware salvo timing is a balance policy,
not a substitute for the authoritative weapon gates.
