# NPC Ship Behaviours: Patrol, Trade, Escort, Flee, Combat on the `ShipIntent` Seam

**Status:** Research brief / specification. No engine or demo code.
**Scope:** NPC ship behaviour in the Newtonian n-body system — patrol
routes, trade runs (planet → station → planet with cargo), escort,
flee, and combat engagement — built entirely on the `ShipIntent` seam
and guidance laws already specified in `docs/research/autopilot.md`.
Manual docking, the ADR-0006 capture gates, guidance (PD + gravity
compensation, Hohmann/Lambert, braking curve), and the
`Approach → Align → Capture` machine are taken as specified; this
document does not re-litigate them.
**Inputs read:** `docs/research/autopilot.md` (seam generalisation
§1, guidance §2, docking FSM §3, NPC §4, intercept planning §5,
determinism §6, tiers §7), `docs/research/gamepad.md` §3
(`ShipIntent`, arbiter, merge rules), `docs/research/determinism.md`
(integer clock, seeded RNG, replay), `docs/adr/0008-perf-budget-and-lod.md`
(2.0 ms physics budget at warp 1, N = 254), `docs/research/gpu-forces.md`
(pair-eval rates), `docs/research/factions.md` (stance/band gating,
NPC faction default), `docs/adr/0006-contacts-and-attachments.md`,
`docs/adr/0007-snapshot-schema.md`, `PLAN-v0.2.md` §2.4/§5.

> **Plan status, stated once.** PLAN-v0.2 defers autopilot travel
> and NPC AI; nothing here authorises building them before manual
> docking is verified. This brief specifies the shape so patrol /
> trade / escort / flee / combat land as *configurations over one
> mechanism*, not five mechanisms.

---

## 0. TL;DR

1. **One seam, per ship, per substep.** Every NPC produces exactly
   one `ShipIntent` per physics substep through the same arbiter as
   the player: `Safety/Abort > Human override (player only) >
   Behaviour > None` (autopilot.md §1.3). Physics only ever sees
   `external_accel`. No teleporting, no velocity overwrites, no
   gravity exemption, no kinematic waypoints — an NPC docks by
   passing the same ADR-0006 gates a player passes.
2. **Behaviour model: a priority-preempted FSM, not a behaviour
   tree and not a flat FSM.** The top level is a small ordered
   selector (preemption guards: `Abort/Safety > Flee > Combat >
   Mission (patrol/trade/escort) > Hold`) — the one thing BTs do
   well. Execution below it is a per-mission FSM with hysteresis,
   integer timers, and one inspectable state per ship, whose leaves
   call the shared guidance laws. §2 argues this against pure BT
   and flat FSM.
3. **Interest management degrades decisions, never physics.**
   All bodies are always integrated by Yoshida-4; LOD and interest
   tiers are presentation/AI-fidelity concepts only (ADR-0008 §3).
   Far NPCs coast on gravity between scheduled burns computed from
   their last plan — they are *slower to think*, not *teleported*.
4. **Determinism rule.** `intent = f(world, ship_id, npc_state,
   config, step_count, pending_sim_events)`. Decisions come only
   from physics sim events and the command log, randomness only
   from a per-NPC seeded RNG stored in snapshot state. Replay
   stores commands, not intents. §6 is the contract.
5. **Perf: physics is the wall, not AI.** At N = 254 the force
   loop already costs the whole 2.0 ms warp-1 budget; each added
   ship is a body, so pairs grow quadratically. Design point:
   **≤ 24 ships (N ≤ 278)** with interest tiers; 32 is a measured
   stretch; > 50 ships requires physics work or replacing other
   bodies, not AI tuning. §7 shows the arithmetic.

---

## 1. The seam, restated for NPCs

autopilot.md §1.2–1.3 already fixes the required plumbing, repeated
here only because every behaviour below assumes it:

- **Per-ship intent store, deterministic order.** `BTreeMap<BodyId,
  ShipIntent>`, never `HashMap`. Physics iterates in `BodyId` order.
- **Autopilot/behaviour producers run once per physics substep,
  inside the substep loop, before `world.step(dt)`**, reading live
  f64 `PhysicsWorld` state. A frame-frozen intent at warp 1000 is
  thousands of substeps stale. Human producers stay frame-sampled;
  NPCs have no device to freeze.
- **Arbiter per ship per substep.** Exactly one producer wins.
  Human override applies only to the player ship; for NPCs the
  top of the arbiter is `Safety/Abort` (contact, well-capture,
  target lost), then the behaviour selector (§2). Human and NPC
  thrust are never blended, merged, or clamped together.
- **Attitude is per-ship state**, integrated once per substep by
  the same attitude-rate loop as the player; thrust is rotated by
  the ship's own orientation and scaled by misalignment cosine.
- **Guidance leaves are shared.** Patrol, trade, escort, flee and
  combat do not invent new laws: they set a *target state*
  (intercept point + desired velocity + braking cap) and call
  PD + gravity compensation (autopilot.md §2.2) or the
  Far-phase Hohmann/Lambert decision (§2.3). Pure pursuit is a
  degraded fallback only, for low-fidelity chase.

---

## 2. Behaviour trees vs state machines: the hybrid decision

### 2.1 What each model is good at

| Dimension | Flat FSM | Behaviour tree | This domain |
|---|---|---|---|
| One inspectable mode ("what is the ship doing?") | Yes — one state | No — status is transient per tick; needs tree visualisation to debug | Wants yes: HUD, snapshot, replay debugging |
| Global interrupt ("flee / engage now, whatever you were doing") | One transition **from every state** — quadratic wiring as states grow [1][2] | One high-priority branch; preemption falls out of re-evaluation [1] | Wants yes: combat/flee must preempt a trade run mid-`Capture` |
| Cyclic, long-running flow (dock → load → transfer → dock; orbit loop) | Natural: stored state, guards, dwell | Awkward: `RUNNING` + blackboard must reconstruct state; forcing cyclic flow into a tree is condition-checking gymnastics [1] | Wants yes: every behaviour is a cycle, not a one-shot task |
| Reuse of logic between agents | Copy states, rewire transitions | Graft a subtree | Guidance reuse is already factored as *leaves* (guidance laws), not tree nodes |
| Cost per decision | Enum + switch | Re-walk tree, re-check conditions every tick | Substep is 1 s; re-checking perception/Lambert every tick is wasteful — decision ticks are staggered (§5) |
| Snapshot / determinism | State = one enum + integer timers + RNG state | State = blackboard contents, `RUNNING` progress, cached queries — must be serialised explicitly or replay diverges | Wants FSM's trivial continuation state |

The canonical failure of the flat FSM is transition explosion when
a global behaviour is added late [1][2]; the canonical failure of
the BT is that it re-derives state every tick and hides
continuation state in a blackboard [1]. Orbital behaviour suffers
both failure modes at once: a trade run is a cyclic multi-leg FSM
whose legs take minutes of sim time, *and* a threat must preempt
it from any leg. Neither pure model is the right shape.

### 2.2 Decision: priority-preempted FSM ("selector over FSMs")

Two layers, kept separate:

```
  SELECTOR (evaluated at the NPC's decision tick, §5)
  ─────────────────────────────────────────────────────
  1. Safety/Abort     contact, well-capture, target lost  ──► Abort FSM
  2. Flee             threat within flee radius & closing ──► Flee FSM
  3. Combat           hostile target in engagement envelope ─► Combat FSM
  4. Mission          assigned behaviour: Patrol / Trade / Escort
  5. Hold             no mission / mission complete / parked

  EXECUTION (every substep, once selector has chosen)
  ─────────────────────────────────────────────────────
  The chosen mission FSM runs: Far → Approach → Align → Capture →
  Docked → (transfer) → …  Its states call guidance leaves.
  Preemption guards (1–3) are checked from EVERY execution state,
  exactly like autopilot.md §3's `Abort` from every state.
```

This is a behaviour tree's priority semantics implemented as an
ordered guard list over explicit states — deliberately *not* a
tick-from-root tree. Consequences, all load-bearing:

- **Preemption is a guard table, not tree re-evaluation.** Adding
  "flee preempts trade" is one guard row, tested exhaustively over
  the transition table. The selector runs only on decision ticks
  (every substep for Tier-0 NPCs, staggered otherwise), never
  re-checks Lambert/perception on a fixed schedule it doesn't need.
- **Execution state is one enum + integer timers + RNG state** in
  `NpcState`, snapshot-serialisable (ADR-0007), with hysteresis
  on every guard exactly as in autopilot.md §3. A BT blackboard
  would have to be serialised field-by-field and audited for
  hidden continuation; here there is nowhere to hide it.
- **De-escalation is explicit.** Leaving `Flee`/`Combat` requires
  the threat to leave perception *and* an integer dwell, then the
  selector falls back to the mission FSM, which re-enters from
  `Far`/`Hold` — never auto-resumes into `Capture`/`Engage`.
  Hysteresis is what stops flee↔combat↔trade chatter.
- **When to revisit.** If the behaviour count grows past ~10
  *independent competing* behaviours (not missions), or designers
  need visual composition, a BT tactical layer *above* this
  selector is the accepted next step [1] — with the blackboard
  promoted into snapshot state first. GOAP/utility AI is rejected
  for now: planning over `(position, velocity, time)` costs is the
  intercept-point problem (autopilot.md §5), not a goal-state
  search, and utility scoring needs floats/tie-breaking that §6
  forbids without integer quantisation.

---

## 3. Behaviour specifications

Common rules for all five: guards on `v_rel`, lateral error,
phase, and dwell — never on position alone; entry thresholds
stricter than exit thresholds (hysteresis); timers are integer
substep counts; every state except `Docked`/`Parked` can reach
`Abort`; cargo, route, and formation data are FSM payload only
(no physics effect until a fuel/mass model lands — see §9).

### 3.1 Patrol

**Structure.** A loop over *phase points on an orbit* around an
anchor body, defined by `(anchor, radius, phase angle, inclination
plane)` — not fixed Cartesian waypoints, which are not on any
orbit (autopilot.md §4). Each phase point is an intercept point
propagated from live state every substep (Kepler predictor for a
dominant body, CW in the near field).

**FSM.** `Orbit → Advance → Hold/Scan → Orbit …`, plus `Abort`.

| State | Entry guard | Guidance | Exit guard |
|---|---|---|---|
| `Orbit` | Assigned orbit / re-entry | PD + gravity comp to next phase intercept point; hold target speed (period match) | Phase error ≤ gate (e.g. 1°) for `N` substeps → advance |
| `Advance` | Phase gate passed | Same law, new target phase point | Phase error ≤ gate → next `Orbit` |
| `Hold/Scan` | Configured dwell at a phase point (e.g. station approach) | Station-keep at the intercept point, `v_des = v_target` | Dwell (integer substeps) elapsed → `Advance` |

**Failure modes.** Period mismatch growing → replan intercept
(phase advance, never a direct thrust at a stale point). Threat
entering perception → selector preempts to `Flee`/`Combat` and
resumes the patrol phase *by phase angle*, not by stored
Cartesian position — the orbit moved while the NPC was away.

### 3.2 Trade run (planet → station → planet, with cargo)

**Structure.** A leg sequence: `SelectDestination → Dock(A) →
Load → Undock → Transfer → Dock(B) → Unload → SelectDestination …`.
Each `Dock` is the full autopilot.md §3 machine
(`Far → Approach → Align → Capture → Docked`); the trade FSM only
owns the *route* and the dwell between legs. Cargo is payload:
a fixed-order list of `(good_id, quantity)` with integer
quantities, carried in `NpcState` so save/load mid-route replays
identically.

| Phase | Behaviour |
|---|---|
| `SelectDestination` | Filter the fixed-order destination list by deterministic conditions only (body exists, port present, faction band permits docking — factions.md §2.3, stance from sim-time lookup). Pick via the NPC's seeded RNG (§6), first draw in fixed order. No market price sampling, no wall-clock "market of the moment". |
| `Dock` | Autopilot §3 machine, unchanged. |
| `Load`/`Unload` | `Docked` state + integer dwell (e.g. 30 substeps). Cargo mutated once, at dwell expiry, as a sim event. Ship stays pinned by ADR-0006; zero intent. |
| `Undock` | Physics separation velocity only; the FSM never commands separation (autopilot.md §3, `Docked`). Then `Far`. |
| `Transfer` | autopilot.md §2.3 decision rule: direct PD at the braking cap if range is short / time matters; Hohmann or Lambert transfer (two PD execution windows) only when the ship is on a different orbit shell and Δv is the scarce resource. Re-predict intercept every decision tick. |

**Failure modes.** Port lost / station destroyed (sim event) →
`Abort → Hold`, route re-selected, never thrust at a dead target.
Destination becomes hostile while in `Transfer` → selector may
preempt to `Flee`; on de-escalation the route re-selects rather
than resuming a stale leg. Overshoot / well-capture detection
(autopilot.md §6.2) → `Abort`, then `Hold`.

### 3.3 Escort

**Structure.** Formation-keeping relative to a *lead* ship
(player or NPC), expressed as an offset in the lead's LVLH frame
(R-bar / V-bar / normal, docking-nav §2.3) — never as a fixed
barycentric position.

**FSM.** `FormUp → Formation → LeadLost → Hold`.

| State | Guidance | Exit guard |
|---|---|---|
| `FormUp` | PD + gravity comp to the formation intercept point; lateral-first; braking cap against separation safety radius | Offset error ≤ gate and `\|v_rel\|` ≤ gate for `N` substeps → `Formation` |
| `Formation` | CW-aware PD to the moving formation point, velocity-matched to the lead | Lead out of perception range → `LeadLost` |
| `LeadLost` | Pursuit of the lead's *predicted intercept point* (lead-prediction fallback, not pure pursuit of its stale position) | Re-acquired → `FormUp`; lost for `M` substeps → `Hold` |
| `Hold` | Station-keep at current relative state | Lead re-acquired / replan → `FormUp` |

Escort of the player is always Tier-0 interest (§5) regardless of
distance, and a safety radius is enforced by the acceleration
cap, never by teleporting the escort away from a collision.

### 3.4 Flee

**Structure.** Threat-relative escape, not "run away in a
straight line" — in a gravity field a straight line falls into
the well it came from.

**FSM.** `Assess → Escape → Break → Hold`.

| State | Behaviour |
|---|---|
| `Assess` | Compute closure rate and escape check: specific orbital energy `ε = v²/2 − μ/r` about the dominant body. If `ε ≥ 0` the ship is already escaping; else decide prograde (raise orbit) vs retrograde (brake) by whether the threat is inside or outside the ship's orbit. |
| `Escape` | PD + gravity comp toward an intercept point on the far side of the threat, with the braking cap; raise-orbit/brake burn per `Assess`. |
| `Break` | Once separation rate is positive and range exceeds the flee radius, kill relative velocity (PD to `v_des` of the intercept point). |
| `Hold` | Station-keep. De-escalate only after threat out of perception *and* integer dwell, then selector falls back to mission. |

**Failure modes.** Closure rate worsening for `N` substeps →
replan intercept (new far-side point), never "push harder" past
the cap. Well-capture signature (altitude/energy monotonically
decreasing, thrust saturated) → `Abort → Hold` (autopilot.md
§6.2). Flee never ends by ramming the threat's orbit to get away
from it: the escape check runs on every replan.

### 3.5 Combat engagement (maneuvering only — no weapons model)

**Scope honesty.** There is no weapon, hull, or damage model in
this project yet (§9). "Combat engagement" here is therefore
*engagement manoeuvring*: acquire a target, intercept it, stay in
an abstract firing envelope, and break off. If weapons land
later, firing becomes an edge action in `ShipIntent` decided by
the same pure function (§1, §6) — never a continuous thrust
blend, never a side channel. An NPC that "shoots" before a
weapon model exists would be inventing physics.

**Target selection (deterministic).** At a decision tick, scan
ships in `BodyId` order; eligible if (a) faction stance is
hostile per factions.md §1.2/§2.3 (static stance, or player
band `hostile` when `aggression` allows attack), and (b) within
the engagement envelope. First eligible target wins; no scoring,
no `HashMap` order. Player ships are targets only under the same
rule — NPC-vs-NPC is the default.

**FSM.** `Detect → Acquire → Intercept → Engage → BreakOff`.

| State | Guidance | Exit guard |
|---|---|---|
| `Detect` | Perception scan on decision tick (Tier-0 only for combat) | Eligible target found → `Acquire` |
| `Acquire` | Lead-pursuit intercept: predicted intercept point, PD velocity command; proportional-navigation lateral add-on only (autopilot.md §2.2) | Inside envelope range, closing → `Intercept` |
| `Intercept` | PD + gravity comp to intercept point; braking cap so the ship arrives at envelope speed, not through the target | In envelope and `\|v_rel\|` manageable → `Engage` |
| `Engage` | Station-keep / slow orbit at the preferred standoff (e.g. 3–5 km, config), velocity-matched; attitude PD on the predicted target position (firing direction if weapons exist) | Target docked, out of envelope for `N` substeps, stance changes, or higher-priority preemption → `BreakOff` |
| `BreakOff` | PD away along +axis, brake to `\|v_rel\|` ≤ gate → `Hold` | Never auto-resume into `Engage` without a fresh `Detect` |

**Failure modes.** Target lost (out of perception) → `Hold`,
not blind pursuit of a stale position. Own ship in a gravity
well while chasing → well-capture `Abort` guard. Engagement
never authorises capture gates against another ship: docking
gates are for ports, and combat does not reuse them.

---

## 4. Guidance reuse (no new laws)

All five behaviours funnel through the single guidance path of
autopilot.md §2: PD + gravity compensation with the braking
curve as the one acceleration cap, intercept-point prediction
(Kepler/CW), Hohmann/Lambert only as Δv/TOF budgets and first-burn
directions, PN only as a lateral add-on. Behaviour differences
are expressed as *intent-space limits* — max acceleration
fraction of `THRUST`, PD gains, perception range, replan interval,
seeded gain jitter — so difficulty/fidelity knobs cannot break
determinism or physics. Two NPCs with identical config and
identical initial state must produce identical intent streams.

---

## 5. Interest management: simulate nearby NPCs fully

### 5.1 Principle

Physics has no interest management. Every body is integrated
every substep; gravity couples all of them, and ADR-0008 §3
forbids LOD from feeding back into physics. Interest management
applies **only to AI decision fidelity**: how often an NPC
re-decides, how fresh its perception is, and how expensive a
plan it may run. A far NPC is still a real body coasting on
gravity between burns it planned earlier — never frozen, never
teleported, never given a velocity it didn't burn for.

The focus is the player ship (`BodyId`, stored in snapshot
state) — never the camera, never `FrameOrigin`, never f32
presentation state, all of which would break §6.

### 5.2 Tiers

| Tier | Membership | Decision tick | Perception | Planning |
|---|---|---|---|---|
| **0 Full** | Within `R₀` (e.g. 50 km) of focus, **or** relevance override: escorting focus, engaging/hostile toward focus, docked at focus's station, or focus docked at its station | Every substep | Fresh, every substep | Intercept re-predicted every substep; Lambert replan every 10 substeps if far |
| **1 Active** | Within `R₁` (e.g. 500 km) of focus, or within `R₁` of its current mission target | Every 5 substeps | Cached from last decision tick | PD only; Lambert replan every 30–60 substeps |
| **2 Cruise** | Otherwise, mission in progress | Every 30 substeps **or** plan expiry / burn window / sim event | Cached; targets from plan only | Precomputed burn windows only; between burns, zero intent and coast |
| **3 Parked** | Mission complete, awaiting dispatch | Event-only | None | Zero intent, pinned or in stable orbit |

Membership hysteresis: promote at `< R`, demote only at `> 1.25·R`
for `N` consecutive substeps, so a ship orbiting near a boundary
does not flap tiers every substep. Tier changes are state
transitions in `NpcState` (snapshot-serialisable), not render
state.

### 5.3 Staggering and event wake-up

- **Decision phases.** Each NPC's decision ticks are offset by a
  phase derived from its `BodyId` (stored, not recomputed from a
  hash of wall time): `decide when (step_count + phase) % interval
  == 0`. This spreads Lambert spikes across substeps instead of
  32 simultaneous solves. If all 32 NPCs replanned on substep 0,
  the frame would spike; staggered, the average cost is flat.
- **Lambert budget.** At most `K` (e.g. 2) Lambert solves per
  substep, taken in `BodyId` order from a deterministic pending
  queue in state; excess solves wait one tick. A deferred solve
  is never dropped — the ship coasts on its last plan meanwhile.
- **Event wake-up.** Physics sim events (contact, capture,
  undock, merge/destruction, separation) are queued per-NPC in a
  `BTreeMap<BodyId, Vec<Event>>` by the physics adapter in fixed
  pair order and consumed at the next substep — even for Tier-3
  NPCs. No wake-up source may be a render, HUD, or device event.
- **Spatial index (only when earned).** Naive perception is
  `O(N_NPC × N_bodies)` distance checks. At 32 NPCs × 254 bodies
  = 8 128 checks per decision tick that is trivial. Build a
  uniform grid (cell = max perception range, integer keys from
  f64 barycentric positions, rebuilt once per substep in `BodyId`
  order) only when `N_NPC > ~64` or measured perception exceeds
  budget. The grid is AI-only; physics keeps its all-pairs loop.
  Do not build it speculatively.

---

## 6. Determinism: decisions from sim events, seeded

### 6.1 The rule (contract)

> NPC behaviour is a pure function of authoritative state:
> `intent = f(world, ship_id, npc_state, config, step_count,
> pending_sim_events)`, evaluated in f64, iterating in
> `BTreeMap`/`BodyId` order, with all randomness from a seeded
> integer RNG state stored in `npc_state`. No `Time`, wall clock,
> `HashMap` iteration, f32/`FrameOrigin`, camera, HUD, device
> state, or unseeded RNG may influence the output.

### 6.2 Consequences

- **Replay stores commands, not intents.** A replay log is
  `(initial snapshot, command sequence)`; the FSM and selector
  re-derive every intent bitwise (determinism.md §7). If a
  behaviour needs a non-re-derivable input (a "random" encounter,
  a price sampled live), that input is a command/log entry or a
  bug — it is not a behaviour input.
- **Events are the only external stimuli.** NPC reactions to the
  player (combat, flee, escort) are triggered by physics sim
  events and logged commands — contact, capture, undock, faction
  band changes applied by the faction manager at a sim event
  (factions.md §4). Perception itself is a pure function of the
  world snapshot at the decision substep; there is no separate
  sensor stream.
- **Seeded, per-NPC RNG.** Each `NpcState` owns an xorshift64*
  state (the integer-only generator already used in
  `system.rs`, seed `42` there) initialised from
  `master_seed XOR f(BodyId, content_id)` by integer arithmetic
  only, zero state rejected. Draws happen only at decision ticks,
  in fixed `BodyId` order. A global RNG would couple NPCs: one
  NPC's extra draw would change every other NPC's route. Per-NPC
  state makes each NPC's stream independent and snapshot-local.
  `range_log`-style transcendentals in decisions are forbidden;
  destination filtering and selection use integer arithmetic.
- **Integer clock.** Timers, dwell, decision intervals, tier
  dwell, and replan intervals count `step_count` (integer).
  Never `sim_time_s`, never frame counts. Guards compare integer
  substep counts and f64 state; tie-breaks (first eligible
  target, first destination) break by `BodyId` / fixed list
  order, never by float score.
- **Snapshot includes `NpcState`** (FSM state, selector choice,
  timers, decision phase, tier, RNG state, route index, cargo,
  formation offset, previous LOS for PN, pending event queue)
  in the demo snapshot section (ADR-0007) with `serde(default)`.
  `ShipIntent` is never persisted; `external_accel` is forced to
  zero on load, as for the player.
- **Platform caveat (inherited).** Bitwise replay is guaranteed
  on the same binary/libm, as for physics (determinism.md §6).
  The AI adds no new transcendental calls on the decision path;
  guidance reuses the physics f64 path. A two-process run of the
  same script is the proof test, same as for autopilot.

### 6.3 Tests that prove it

`replay_determinism` extended: 1000 fixed substeps from a snapshot
with 24 NPCs in mixed tiers, twice, bitwise. Save mid-`Transfer`
and mid-`Engage`, reload, 1000 substeps bitwise identical.
Selector exhaustiveness: every (state × preemption) pair has a
defined transition and none flaps under a sinusoidal threat.
Seeded-route test: two NPCs with different `BodyId`s draw
independent destination streams; same `BodyId`, same seed →
identical stream. Tier-flap test: ship held at `1.1·R` for 1000
substeps changes tier at most once.

---

## 7. Perf budget: how many NPCs at N ≈ 254?

### 7.1 The binding constraint is physics, not AI

Numbers below are estimates from the measured/derived baselines
in ADR-0008 and gpu-forces.md, to be replaced by `--bench`
measurements — not measurements themselves.

- Force loop: `N(N−1)/2` pairs per force evaluation, 3
  evaluations per Yoshida-4 step. At N = 254: **32 131 pairs,
  96 393 pair-evals per substep**. The 2.0 ms warp-1 physics
  budget (ADR-0008 §2) implies an effective ~48M pair-evals/s,
  inside the 20–100M/s CPU f64 range in gpu-forces.md §2.
- Every NPC ship is a `Body`. Adding `S` ships gives
  `N = 254 + S` and physics cost grows with pairs:

| Ships added | N | Pairs / eval | Physics vs 254 baseline | Verdict (warp 1, 2.0 ms budget) |
|---:|---:|---:|---:|---|
| 0 | 254 | 32 131 | 1.00× | Baseline |
| 16 | 270 | 36 285 | +12.9% | Within ~2.3 ms — design floor |
| 24 | 278 | 38 503 | +19.8% | **Design point** (~2.4 ms: needs bench; see §7.3) |
| 32 | 286 | 40 755 | +26.8% | Stretch (~2.5 ms) |
| 50 | 304 | 46 056 | +43.3% | ~2.9 ms — breaks budget |
| 100 | 354 | 62 511 | +94.5% | ~3.9 ms — roughly doubles |

So the honest answer is **~24 ships at the warp-1 gate, 32 as a
measured stretch, and no number above ~50 without physics work
or replacing non-ship bodies** (e.g. converting decorative
asteroid bodies to ships keeps N constant). AI tuning cannot fix
a quadratic force loop.

### 7.2 AI cost (the part that *is* tunable)

Per-substep AI estimates, to be measured and budgeted in
`PerfStats` (§7.3):

- **PD guidance leaf:** a handful of vector ops plus gravity
  compensation. Reusing the `AccelCache` acceleration (O(1))
  or computing `a_grav` on demand over N = 254 bodies (~1–3 µs
  per ship) — call it **1–5 µs per full NPC per substep**.
- **Decision tick:** selector + guards + perception scan
  (8 128 distance checks for 32 NPCs ≈ tens of µs, staggered).
- **Lambert solve:** iterative, **~20–100 µs** — 10–50× a PD
  leaf. This is why Lambert is budgeted (`K = 2` solves/substep,
  §5.3) and staggered, and why Tier-1/2 NPCs rarely solve one.

At 32 NPCs with interest tiers (say 8 Tier-0, 12 Tier-1, 12
Tier-2), average AI is roughly **0.1–0.25 ms per substep** —
about 5–12% of the 2.0 ms physics budget. At warp 1 that is
one substep per second of wall time, so AI is invisible in frame
time; at warp 100 the frame executes ~1.7 substeps on average
(≈0.4 ms AI/frame); at warp 1000 ~17 substeps/frame (≈3–4 ms
AI/frame) — acceptable only because ADR-0008 explicitly does
not budget 60 FPS at warp 1000. All-NPCs-Tier-0 with a Lambert
replan every substep would be ~3 ms/substep and is forbidden by
§5.3; that configuration is a bug, not a tuning choice.

### 7.3 Measurement and caps

Extend `PerfStats` (ADR-0008 §1.1) with: `ai_ms` per substep
loop, `npc_tier_counts` (Tier-0/1/2/3), `lambert_solves` per
frame, `decision_ticks` per frame. Budget rules:

- **AI ≤ 0.5 ms per substep** (p95, warp 1) at the 24-ship
  design point; warn above 0.25 ms.
- **≤ 2 Lambert solves per substep**, deferred solves queued,
  never dropped.
- Bench scenes: add a ship-populated scene (24 NPCs, mixed
  tiers) to `--bench` and report `ai_ms` separately from
  physics — do not mix NPC counts into the 254-body baseline
  table. If the 24-ship point misses 2.0 ms physics on the 740M,
  the fix is in priority order: (1) interest tiers tighter,
  (2) fewer ships, (3) physics work — never by culling physics
  bodies or degrading contact/gravity.
- **Render is a separate wall.** Each NPC ship visual is a draw
  call; ADR-0008's render budget is not protected by AI tiers.
  NPC visuals need shared-mesh/instancing treatment like the
  decorative rocks before ship counts grow; that is a render
  decision, not an AI one.

---

## 8. Implementation sketch (for the implementing task, not this doc)

1. **Guidance reuse:** NPC leaves call the autopilot.md §2
   `compute_intent` core with per-behaviour configs; no new
   guidance code. Tests: gravity-comp equilibrium, braking cap,
   Lambert round-trip (already required by autopilot.md §8).
2. **Selector + mission FSMs:** `NpcState` with transition tables
   as data, integer timers, preemption guard table. Tests:
   exhaustive transition table, no-chatter, patrol holds period,
   trade completes dock-to-dock headlessly, escort holds offset,
   flee increases separation, combat engages/breaks off.
3. **Interest manager:** tier assignment with hysteresis,
   staggered decision phases, Lambert budget queue, event
   wake-up. Tests: tier-flap, stagger spread, deferred Lambert
   never dropped, Tier-3 wakes on contact event.
4. **Determinism:** per-NPC seeded RNG in state, snapshot
   section, replay tests (§6.3).
5. **Perf:** `PerfStats` AI fields + 24-ship bench scene (§7.3).

---

## 9. Non-goals and open decisions

- **Weapons, hull, damage, fuel, cargo mass effects:** none
  exist. Combat is manoeuvring only (§3.5); trade cargo has no
  physics effect (§3.2); fuel would change the §2.3
  Hohmann-vs-PD decision rule. Each needs its own ADR/spec
  before an NPC behaviour may depend on it.
- **Economy-driven routing:** destination choice is seeded over
  an eligible list (§3.2). Price-driven routing would couple
  NPCs to the economy's update order and must re-prove §6.
- **Faction wars / NPC-vs-NPC campaigns:** stance is static
  (factions.md); dynamic faction-vs-faction aggression is
  deferred there. Combat targets are opportunistic only.
- **Player-initiated NPC orders:** hailing is factions.md's
  entry point; issuing commands to NPCs is out of scope until
  that lands. The arbiter has no slot for it yet.
- **Open:** exact tier radii (`R₀`, `R₁`), decision intervals,
  and engagement envelope values are config placeholders to tune
  against bench + playability; whether `NpcState` lives in
  `stellar-physics` (pure, headless) vs demo-side (content
  IDs) follows autopilot.md §1.2's same split.

---

## References

Internal (authoritative for this project):

- `docs/research/autopilot.md` — `ShipIntent` seam (§1),
  guidance laws (§2), docking FSM (§3), NPC sketch (§4),
  intercept planning (§5), determinism (§6), human tiers (§7).
- `docs/research/gamepad.md` §3 — `ShipIntent` shape, producer /
  consumer schedule, arbiter, merge rules.
- `docs/research/docking-nav.md` — relative state (§2), Hill/CW
  (§3), capture gates (§4), braking curve (§5.4).
- `docs/research/determinism.md` — bitwise replay, integer
  `step_count` clock, seeded xorshift RNG (§6), replay design (§7).
- `docs/adr/0008-perf-budget-and-lod.md` — 2.0 ms physics budget
  at warp 1, N = 254, `PerfStats`, LOD presentation-only (§3).
- `docs/research/gpu-forces.md` — pair-eval rates (20–100M
  pair/s CPU f64), 3 force evals per Yoshida-4 step.
- `docs/research/factions.md` — faction stance/bands (§1–2),
  NPC faction default (§2.3), sim-event reputation (§4).
- `docs/adr/0006-contacts-and-attachments.md` §2 — capture
  gates, pinning, undock velocity. `docs/adr/0007-snapshot-schema.md`
  — snapshot sections, `ShipIntent` re-derived on load.
- `PLAN-v0.2.md` §2.4, §5 — determinism, perf budget table.
- `crates/stellar-demo/src/main.rs` — `THRUST = 3000`,
  `SUBSTEP = 1.0`, `MAX_SUBSTEPS_PER_FRAME = 8_000`.

External:

1. Behaviour Trees vs Finite State Machines:
   <https://www.behaviortrees.com/learn/behavior-trees-vs-state-machines/>
   — FSM transition explosion on global interrupts, BT blackboard
   and re-evaluation costs, hybrid "BT for decisions, FSM for
   execution" pattern (§2.1–2.2).
2. Nystrom, R., *Game Programming Patterns* — State:
   <https://gameprogrammingpatterns.com/state.html> — state
   machines, hierarchical/pushdown variants, scaling limits.
3. Liu, E. & Theodoropoulos, G. (2014), "Interest management
   for distributed virtual environments: A survey", *ACM
   Computing Surveys* 46(4) — interest management as relevance
   determination, distinct from simulation authority (§5.1).
4. Boulanger, J.-S., Kienzle, J. & Verbrugge, C. (2006),
   "Comparing interest management algorithms for massively
   multiplayer games", *ACM NetGames 2006* — measured interest
   management in a live MMO (§5).
5. Lockstep determinism (fixed timestep, seeded RNG as snapshot
   state, input-only replay, per-tick checksums):
   <https://www.xepsa.net/manual/book/networking/lockstep-determinism>;
   see also determinism.md §6–7 for the project-local form.
